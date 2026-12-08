//! 本机「哪几条会话我最近点开过」—— **只给左栏排序用**。
//!
//! 为什么需要它：引擎的 `/v1/sessions` 对一条 entry 都没有的会话不给任何时间
//! （`updatedAt` / `last` 都是 `null`，实测 149 条主线里 134 条如此），于是这 134 条
//! 之间只能按会话 id 排 —— 那是「什么时候建的」，不是「我什么时候碰过它」。
//!
//! 边界（`decisions.md` 2026-11-16「本机最近打开」那条）：
//! - 只存 `(库 id, 会话 id) → 打开时间`。不存消息、不存标题、**不写引擎、不上报**；
//! - 引擎给了内容（`last`）就以引擎为准，这份只排在「引擎没话说」的那一堆里；
//! - 换机器就没了 —— 这是**这台机器的使用痕迹**，不是数据，跟置顶（内核真相）
//!   不是一回事，所以两者不该混在一个文件里。
//!
//! ## 库维度（Desk#105）
//!
//! 不同库的会话 id 会重复（每库 root=1、自己的 next_id），裸 `id` 键一定串库。
//! 所以这里用**嵌套 map**：`{dbId: {id: ts}}` —— 不拼 `"{db}|{id}"` 那种字符串键
//! （库 id / 会话 id 都可能含分隔符，拼键要转义、要防注入），JSON 上一层 `dbs` 对象就够。
//!
//! 盘上带版本位（旧 `recent.json` 是裸 map，**没有**版本位，这是它以前的老毛病）：
//!
//! ```text
//! v1（旧）: {"2": 1794222429, "14": …}          // 无库维度
//! v2（新）: {"v":2,"dbs":{"default":{"2":1794222429}}}
//! ```
//!
//! **迁移**：读到没有 `dbs` 的顶层（v1 裸 map）就按 [`crate::local_store::DEFAULT_DB`]
//! 领养，然后把新形状原子写回。重跑时读到的是 v2，走 `dbs` 分支，不再迁移 —— 幂等。

use std::collections::HashMap;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DIR: &str = "nousdesk";
const FILE: &str = "recent.json";
/// 留多少条（**每个库各算**）。149 条主线全记也就 4 KB，512 够覆盖好几轮「清空重来」，
/// 又不至于让文件无限长（点开一条就写一次盘，写的东西得有个上限）。
const KEEP: usize = 512;
/// 盘上格式版本。`1` = 裸 `{id: ts}`（无库维度，只读兼容）；`2` = `{v,dbs:{db:{id:ts}}}`。
const VERSION: u64 = 2;

/// 库 id → (会话 id → 最后一次打开它的时间（unix 秒）)。
#[derive(Clone, Debug, Default)]
pub struct Recent {
    dbs: HashMap<String, HashMap<i64, u64>>,
}

impl Recent {
    /// `~/.local/share/nousdesk/recent.json`（Windows 是 `%LOCALAPPDATA%`）。
    pub fn path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|dir| dir.join(DIR).join(FILE))
    }

    /// **任何失败都回空表**：没文件、没目录、写坏了 —— 排序退化成老样子，不能拦启动。
    /// 读到旧形状会在 [`Recent::load_from`] 里顺手迁移写回。
    pub fn load() -> Self {
        Recent::path()
            .map(|path| Recent::load_from(&path))
            .unwrap_or_default()
    }

    /// 记下「现在在 `db` 库里打开了 `id`」。已经记过就刷新时间。
    pub fn touch(&mut self, db: &str, id: i64) {
        self.remember(db, id, crate::local_store::now_secs());
    }

    /// 指定时间记账。测试和 `touch` 共用一条路，免得测试碰真时钟。
    pub(crate) fn remember(&mut self, db: &str, id: i64, ts: u64) {
        self.dbs
            .entry(db.to_string())
            .or_default()
            .insert(id, ts);
        self.trim(db);
    }

    pub fn ts(&self, db: &str, id: i64) -> Option<u64> {
        self.dbs.get(db).and_then(|m| m.get(&id)).copied()
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Recent::path().ok_or_else(|| "找不到数据目录".to_string())?;
        self.save_to(&path)?;
        Ok(path)
    }

    /// 某个库超过上限就只留最新的那些（按库各算，不跨库挤）。
    /// `retain` 之后还是可能略多，无所谓 —— 下一轮会再收。
    fn trim(&mut self, db: &str) {
        let Some(map) = self.dbs.get_mut(db) else {
            return;
        };
        if map.len() <= KEEP {
            return;
        }
        let mut all: Vec<(i64, u64)> = map.iter().map(|(k, v)| (*k, *v)).collect();
        all.sort_by_key(|(_, ts)| std::cmp::Reverse(*ts));
        all.truncate(KEEP);
        *map = all.into_iter().collect();
    }

    // ── 可测的两步（不碰真实路径 / 时钟）────────────────────────────

    /// 读文件。旧形状（v1 裸 map）会被**领养进 default 并原子写回 v2**，所以这个函数
    /// 对旧文件有副作用（一次性迁移）；对新文件 / 坏文件 / 未来版本（`v > VERSION`）无副作用。
    pub(crate) fn load_from(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Recent::default();
        };
        let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
            return Recent::default();
        };
        // 版本位：旧裸 map 没有 `v`（按 0 算）；`v > VERSION` 是将来格式 —— **只读不写回**，
        // 免得把不认识的字段抹掉（口径同 `outbox.rs`）。
        let v = root.get("v").and_then(|v| v.as_u64()).unwrap_or(0);
        if v != VERSION {
            log::warn!("recent.json 版本位是 {v}（认得的是 {VERSION}），按认得的字段尽量读");
        }
        // 新形状：{"v":2,"dbs":{db:{id:ts}}}。带了 `dbs` 就按它读，**不写回**（已是最新形状）。
        if let Some(dbs) = root.get("dbs").and_then(|d| d.as_object()) {
            let mut recent = Recent::default();
            for (db, ids) in dbs {
                let Some(ids) = ids.as_object() else {
                    continue;
                };
                let per = parse_id_times(ids);
                if !per.is_empty() {
                    recent.dbs.insert(db.clone(), per);
                }
            }
            return recent;
        }
        // 旧形状（v1 裸 map）：顶层就是 `{id: ts}`，无库维度 → 按 default 领养。
        let mut recent = Recent::default();
        if let Some(map) = root.as_object() {
            let per = parse_id_times(map);
            if !per.is_empty() {
                recent
                    .dbs
                    .insert(crate::local_store::DEFAULT_DB.to_string(), per);
            }
        }
        // **读旧 → 写新（原子 rename）**。只对**更旧**的版本写回：`v >= VERSION` 只读不写。
        // 幂等：写回后 v == VERSION，下次不再进来。
        if v < VERSION {
            if let Err(e) = recent.save_to(path) {
                log::warn!("recent.json 迁移写回失败（不影响排序，下次再试）：{e}");
            }
        }
        recent
    }

    pub(crate) fn save_to(&self, path: &Path) -> Result<(), String> {
        // 用 BTreeMap 让输出稳定（重跑字节一致，便于 diff / 测试）。
        let mut dbs: BTreeMap<String, BTreeMap<String, serde_json::Value>> = BTreeMap::new();
        for (db, ids) in &self.dbs {
            if ids.is_empty() {
                continue;
            }
            let mut per: BTreeMap<String, serde_json::Value> = BTreeMap::new();
            for (id, ts) in ids {
                per.insert(id.to_string(), serde_json::Value::from(*ts));
            }
            dbs.insert(db.clone(), per);
        }
        let file = serde_json::json!({ "v": VERSION, "dbs": dbs });
        let text = serde_json::to_string(&file).map_err(|e| format!("序列化失败：{e}"))?;
        // tmp + rename：写一半崩了，盘上还是上一份完整的（迁移也靠它保证原子）。
        crate::local_store::write_atomic(path, &text)
    }
}

/// 把一个 `{id: ts}` 对象解成 `id → ts`：值可能是浮点 / 字符串（手改过 / 别的工具写的），
/// 收不下的键值单个丢掉，别让一行坏数据废整份排序。两个形状（v2 的每库 / v1 裸 map）共用这一段。
fn parse_id_times(ids: &serde_json::Map<String, serde_json::Value>) -> HashMap<i64, u64> {
    let mut per = HashMap::new();
    for (key, value) in ids {
        let (Ok(id), Some(ts)) = (key.parse::<i64>(), value.as_u64()) else {
            continue;
        };
        per.insert(id, ts);
    }
    per
}

#[cfg(test)]
mod tests {
    // 只取需要的名字：`use super::*` 会把一堆宏再展开一层（见 theme.rs 里那条注释）。
    use super::Recent;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nousdesk-recent-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("nested").join("recent.json")
    }

    fn read_json(path: &std::path::Path) -> serde_json::Value {
        let text = std::fs::read_to_string(path).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn 存了能读回来() {
        let path = tmp("roundtrip");
        let mut recent = Recent::default();
        recent.remember("default", 2, 1_700_000_000);
        recent.remember("default", 1539, 1_700_000_100);
        recent.save_to(&path).unwrap();

        let back = Recent::load_from(&path);
        assert_eq!(back.ts("default", 2), Some(1_700_000_000));
        assert_eq!(back.ts("default", 1539), Some(1_700_000_100));
        assert_eq!(back.ts("default", 999), None);
    }

    #[test]
    fn 没文件或者写坏了都回空表() {
        assert!(Recent::load_from(&tmp("missing")).ts("default", 1).is_none());

        let path = tmp("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ 这不是 json").unwrap();
        assert!(Recent::load_from(&path).ts("default", 1).is_none());
    }

    /// 混进一行坏数据不能把整份记录废掉（手改过文件、别的工具写过都可能）。
    #[test]
    fn 坏掉的单行只丢那一条() {
        let path = tmp("mixed");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // 旧形状（v1 裸 map）：解析时会被领养进 default。
        std::fs::write(&path, r#"{"2":1700000000,"坏键":5,"14":1.5,"25":"x"}"#).unwrap();
        let back = Recent::load_from(&path);
        assert_eq!(back.ts("default", 2), Some(1_700_000_000));
        assert_eq!(back.ts("default", 14), None, "浮点收不下就丢");
        assert_eq!(back.ts("default", 25), None, "字符串收不下就丢");
    }

    /// 点开的条数没有上限的话文件会一直长；这条钉住「超出就只留最新的」。
    #[test]
    fn 超过上限只留最新的() {
        let mut recent = Recent::default();
        for i in 0..(super::KEEP as i64 + 20) {
            recent.remember("default", i, 1_000 + i as u64);
        }
        assert_eq!(recent.ts("default", 0), None, "最老的被挤掉");
        assert!(
            recent.ts("default", super::KEEP as i64 + 19).is_some(),
            "最新的还在"
        );
        assert_eq!(
            recent.dbs.get("default").map(|m| m.len()),
            Some(super::KEEP),
            "留下的正好是上限那么多条"
        );
    }

    /// **两库同 id 不串**：同一个会话 id 在两个库里各记各的时间。
    #[test]
    fn 两库同id不串() {
        let path = tmp("two-dbs");
        let mut recent = Recent::default();
        recent.remember("default", 5, 100);
        recent.remember("work", 5, 900);
        recent.save_to(&path).unwrap();

        let back = Recent::load_from(&path);
        assert_eq!(back.ts("default", 5), Some(100));
        assert_eq!(back.ts("work", 5), Some(900));
        // 只在一个库里记过，另一个库查不到（不继承）。
        assert_eq!(back.ts("default", 900), None);
    }

    /// 上限（`KEEP`）**按库各算**：一个库爆了不挤另一个库；本库自己超了才挤最老的。
    #[test]
    fn 上限按库各算不互相挤() {
        let mut recent = Recent::default();
        for i in 0..super::KEEP as i64 {
            recent.remember("default", i, 1_000 + i as u64);
        }
        // default 已满；往 work 记一条不该把 default 挤掉。
        recent.remember("work", 999, 9_000);
        assert_eq!(recent.dbs.get("default").map(|m| m.len()), Some(super::KEEP));
        assert_eq!(recent.ts("work", 999), Some(9_000));
        // 再往 default 记一条最新的：挤掉最老的，总数仍 KEEP。
        recent.remember("default", 100_000, 99_999);
        assert_eq!(recent.dbs.get("default").map(|m| m.len()), Some(super::KEEP));
        assert!(recent.ts("default", 100_000).is_some());
    }

    /// **旧文件升级后原样可用**：v1 裸 map → default 库领养，且盘上写成 v2。
    #[test]
    fn 旧裸map按default领养并写回v2() {
        let path = tmp("migrate");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"2":1700000000,"14":1700000100}"#).unwrap();

        let back = Recent::load_from(&path);
        assert_eq!(back.ts("default", 2), Some(1_700_000_000));
        assert_eq!(back.ts("default", 14), Some(1_700_000_100));

        // 盘上已经变成新形状（迁移落盘）。
        let disk = read_json(&path);
        assert_eq!(disk["v"], 2, "写回带版本位");
        assert_eq!(disk["dbs"]["default"]["2"], 1_700_000_000u64);
        assert!(disk.get("dbs").is_some(), "顶层有 dbs");
    }

    /// **迁移幂等**：同一个旧文件连着读两次，条目一条不多、一条不少、值不变。
    #[test]
    fn 迁移幂等_重跑不重复() {
        let path = tmp("idempotent");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"2":1700000000,"14":1700000100}"#).unwrap();

        let first = Recent::load_from(&path);
        let first_len = first.dbs.get("default").map(|m| m.len());
        // 第二次读的是第一次写回的 v2，不该再迁移、不再重复。
        let second = Recent::load_from(&path);
        assert_eq!(second.dbs.get("default").map(|m| m.len()), first_len);
        assert_eq!(second.ts("default", 2), Some(1_700_000_000));
        assert_eq!(first_len, Some(2), "两条旧记录都在");

        // 第三次也不变。
        let third = Recent::load_from(&path);
        assert_eq!(third.dbs.get("default").map(|m| m.len()), Some(2));
    }

    /// **未来版本（`v > VERSION`）只读不写回**：把认得的字段尽量读出来，但盘上字节一个
    /// 都不许变 —— 否则 v3+ 多出来的字段会被当成 v1 领养、覆写成 v2 抹掉（丢字段）。
    #[test]
    fn 未来版本只读不写回_盘上字节不变() {
        let path = tmp("future");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // v99 + 裸 map：不认版本的话会被当 v1 领养并写回 v2，`future` 字段就没了。
        let original = r#"{"v":99,"7":123,"future":"别抹掉"}"#;
        std::fs::write(&path, original).unwrap();

        let back = Recent::load_from(&path);
        assert_eq!(back.ts("default", 7), Some(123), "认得的老字段尽量读");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original,
            "v > VERSION 只读，盘上字节不变"
        );
    }
}
