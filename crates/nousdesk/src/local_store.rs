//! 本机小工具的三件共用件：**读时钟 / 造不撞的 id / 原子写**。
//!
//! 这三件事原本在 `draft_store.rs`、`outbox.rs`、`retry.rs` 里各写了一遍（评审
//! 2026-12-05 的 Duplicated Code）：`outbox::stamp()` 与 `retry::anchor()` 是同一段
//! `compare_exchange` 单调纳秒、`draft_store::save_to` 与 `outbox::save_to` 是同一段
//! tmp + rename、`draft_store::now()` 与 `outbox::now_secs()` 逐字相同。复制第三份之前
//! 先来这儿看一眼。
//!
//! 边界：**只碰本机的小文件与系统时钟**，不碰 HTTP、不碰 GPUI、不认识任何业务字段。
//! 用到它的都是「这台机器的使用痕迹」（草稿 / 发件箱 / 幂等锚），丢了不该拦启动。

use std::path::Path;

/// 默认库 id。多库（Desk#105）之前所有本地状态都只有「一个库」，迁移时旧数据
/// 按这个库领养；新写盘一律带库维度，`(dbId, id)` 复合键，库 id 用真值。
/// 引擎侧默认库也叫 `default`（NousDesk#103 产品口径）。
///
/// 这不是「引擎地址」那种配置项：它是一个**贯穿本地状态 schema 的常量**，
/// 等 #106 把库维度接上引擎路由后由 `Desktop.db` 携带，别在调用点再写字面量。
pub(crate) const DEFAULT_DB: &str = "default";

/// 现在（unix 秒）。所有落盘函数都收 `at` 参数，测试就不必碰真时钟；
/// 生产路径统一从这里取，别在调用点再写一遍 `SystemTime::now()`。
pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 单调推过的纳秒：同一纳秒里连调两次（时钟精度不够 / 并发）就把上一次 +1，
/// 所以**两次调用一定给出不同的数**。
///
/// 用途都是「造一个不撞的 id」：幂等锚（`retry::anchor`，撞了引擎当重放直接丢消息）
/// 与发件箱条目身份证（`outbox::new_id`，撞了两行抽屉 id 重了）。用毫秒时间戳 +
/// 正文长度那种会撞。
pub(crate) fn unique_nanos() -> u64 {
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
    n
}

/// tmp + rename 的原子写：写一半崩了，盘上还是上一份完整的。
///
/// `path.with_extension("json.tmp")` 和目标是**同一个目录**，Linux 上 `rename` 是原子的。
/// rename 失败时顺手把 tmp 清掉 —— 留一个 `*.json.tmp` 在数据目录里只会让人以为坏了。
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建不了目录 {}：{e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("换不了 {} → {}：{e}", tmp.display(), path.display())
    })
}

#[cfg(test)]
mod tests {
    // 只取需要的名字（`use super::*` 会把宏再展开一层，见 `theme.rs` 的注释）。
    use super::{now_secs, unique_nanos, write_atomic};
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nousdesk-local-store-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("nested").join("file.json")
    }

    /// 时钟读得回来（别把 1970 当成现在）。
    #[test]
    fn 时钟读得回来() {
        assert!(now_secs() > 1_600_000_000);
    }

    /// 同一纳秒里连调也必须不同 —— 幂等锚与发件箱 id 都靠这一条。
    #[test]
    fn 纳秒不撞() {
        let seen: std::collections::HashSet<u64> = (0..2000).map(|_| unique_nanos()).collect();
        assert_eq!(seen.len(), 2000);
    }

    /// 原子写：写完不留 tmp、覆盖写也行。
    #[test]
    fn 原子写不留_tmp_且能覆盖() {
        let path = tmp("atomic");
        write_atomic(&path, "第一次").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "第一次");
        assert!(!path.with_extension("json.tmp").exists(), "tmp 没被 rename 走");
        write_atomic(&path, "第二次").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "第二次");
    }
}
