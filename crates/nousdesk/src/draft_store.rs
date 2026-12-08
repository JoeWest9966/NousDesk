//! 输入框草稿 + 「清空 / 大改写之前」的快照 —— **本机**的，不上报、不写引擎。
//!
//! 为什么要它（票 #59 · demo 02-C）：`TextareaState` 自带撤销栈，但撤销栈跟着**进程**
//! 走 —— 崩了、升级重启、`Ctrl+W` 关窗之后一个字都捞不回来；手滑全选删除也不是每次
//! 都还能 Ctrl+Z（`set_value` 还会清掉撤销栈，见 `坑.md`）。所以这里落一份到盘上：
//! 每会话一条**当前草稿**，外加最近若干条**清空/大改写之前的快照**。
//!
//! 边界：
//! - 只存「输入框里还没发出去的字」，不存消息正文、不存标题、不写引擎、不上报；
//! - 不碰 HTTP、不进 `desktop.toml`、不加 capability 开关（纯本地，零设置项）；
//! - 读坏了不拦启动：`load()` 一律回空表 + `log::warn!`（照 `recent.rs` 的规矩）。
//!
//! 为什么是**一份 JSON**（`~/.local/share/nousdesk/drafts.json`）而不是每会话一个文件：
//! 一次 `save` 就是一次 tmp + rename 的原子写，不用扫目录、也不会出现「切会话写一半
//! 崩了留下半个文件」；会和用户偏好无关，跟 `recent.json` 同一个形状、同一个目录。
//! 体积有上限（见下面三个常量），量级就是几十 KB。
//!
//! ## 库维度（Desk#105）
//!
//! 不同库的会话 id 会重复，裸 `id` 键会串库。盘上是**嵌套 map**：`{dbId: {id: Entry}}`，
//! 内存里也是 `db → (id → Entry)`。`latest()` 只在**指定库**里找「最近编辑的那条」——
//! 否则一启动就把别的库的草稿填进输入框（票面 `§9` 风险 3）。
//!
//! 判定逻辑（该不该存快照、该不该写盘、摘要/相对时间）全是**纯函数**，单测直接钉；
//! 真实路径只在 `path()/load()/save()` 这三个门里出现，测试只碰 `temp_dir()`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DIR: &str = "nousdesk";
const FILE: &str = "drafts.json";
/// 盘上的格式版本。`1` = 单库 `{v,sessions:{id:Entry}}`（或裸 `{id:Entry}`）；
/// `2` = 带库维度 `{v:2,dbs:{db:{id:Entry}}}`。读到 `1` 会按 default 领养并写回。
const VERSION: u64 = 2;

/// 每个会话留几份快照。20 份 × 几百字 ≈ 一屏能翻完，也不会让文件长胖。
const KEEP_SNAPS: usize = 20;
/// 每个会话**快照总字节**上限。快照是「整段旧草稿」，按字节算才有意义
/// （按条数算的话，20 条长粘贴能把文件顶到几 MB）。
const SNAP_BYTES: usize = 64 * 1024;
/// 最多记多少个会话（**每个库各算**）。超出只留最近写过的（这台机器的使用痕迹，不是数据）。
const KEEP_SESSIONS: usize = 200;
/// 输入框改动到这个间隔才写一次盘：每敲一个字就 `fs::write` 是白烧 SSD，
/// 而彻底不写又会丢最后几个字 —— 400ms「节流 + 补尾」是两者的折中（同 `win_geom`）。
pub(crate) const FLUSH_EVERY: Duration = Duration::from_millis(400);

/// 判「大幅改写」的阈值（字节）：一次改动里**从编辑点往后丢掉**这么多，才值得留快照。
/// 16 字节约 5 个汉字 —— 正常打字回删几个字不该刷快照。
const BIG_EDIT: usize = 16;
/// 清空时，旧内容短于这个字数就不留快照（打一个字又删掉不算误删）。
const MIN_SNAP_CHARS: usize = 4;

/// 一条快照：清空 / 大改写**之前**那段文字的原文 + 存下的时间（unix 秒）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snap {
    pub text: String,
    pub at: u64,
}

/// 一个会话：当前草稿 + 快照（**最新的在前**，面板直接照着画）。
#[derive(Clone, Debug, Default)]
struct Entry {
    draft: String,
    /// 最后一次写这条的时间（unix 秒）。启动时「恢复最近一次编辑的那条」就看它。
    at: u64,
    snaps: Vec<Snap>,
}

// ── 盘上的形状（只在 load/save 里出现）──────────────────────────────

#[derive(serde::Deserialize, serde::Serialize)]
struct File {
    v: u64,
    /// 库 id → (会话 id → 那一条)。JSON 的键只能是字符串，所以两层都用 String。
    dbs: std::collections::BTreeMap<String, std::collections::BTreeMap<String, EntryJson>>,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct EntryJson {
    #[serde(default)]
    at: u64,
    #[serde(default)]
    draft: String,
    #[serde(default)]
    snaps: Vec<SnapJson>,
}

impl EntryJson {
    fn into_entry(self) -> Entry {
        Entry {
            draft: self.draft,
            at: self.at,
            snaps: self
                .snaps
                .into_iter()
                .map(|s| Snap {
                    text: s.text,
                    at: s.at,
                })
                .collect(),
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
struct SnapJson {
    #[serde(default)]
    at: u64,
    #[serde(default)]
    text: String,
}

/// 全部草稿。内存里是「库 → 会话 → 条目」。落盘由调用方按 400ms 节流调 `save()`。
#[derive(Clone, Debug, Default)]
pub(crate) struct Store {
    db: HashMap<String, HashMap<i64, Entry>>,
}

impl Store {
    /// `~/.local/share/nousdesk/drafts.json`（Windows 是 `%LOCALAPPDATA%`）。
    pub(crate) fn path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|dir| dir.join(DIR).join(FILE))
    }

    /// **任何失败都回空表**：没文件、没目录、写坏了 —— 草稿没了只是回到「没有这一层」，
    /// 不能拦启动。旧形状会在 [`Store::load_from`] 里迁移写回 v2。
    pub(crate) fn load() -> Self {
        Store::path()
            .map(|path| Store::load_from(&path))
            .unwrap_or_default()
    }

    pub(crate) fn save(&self) -> Result<PathBuf, String> {
        let path = Store::path().ok_or_else(|| "找不到数据目录".to_string())?;
        self.save_to(&path)?;
        Ok(path)
    }

    /// 某库某会话的当前草稿。没有就是空串。
    pub(crate) fn draft(&self, db: &str, id: i64) -> &str {
        self.db
            .get(db)
            .and_then(|m| m.get(&id))
            .map(|e| e.draft.as_str())
            .unwrap_or("")
    }

    /// 某库某会话的快照，**最新的在前**。
    pub(crate) fn snaps(&self, db: &str, id: i64) -> &[Snap] {
        self.db
            .get(db)
            .and_then(|m| m.get(&id))
            .map(|e| e.snaps.as_slice())
            .unwrap_or(&[])
    }

    /// 记一条当前草稿（`text` 空 = 这条会话没草稿了）。
    pub(crate) fn set_draft(&mut self, db: &str, id: i64, text: &str, at: u64) {
        if text.is_empty() {
            // 空草稿不单独留一条（除非还有快照要留着）。
            let mut remove = false;
            if let Some(e) = self.db.get_mut(db).and_then(|m| m.get_mut(&id)) {
                e.draft.clear();
                e.at = at;
                remove = e.snaps.is_empty();
            }
            if remove {
                if let Some(m) = self.db.get_mut(db) {
                    m.remove(&id);
                }
            }
            return;
        }
        let entry = self
            .db
            .entry(db.to_string())
            .or_default()
            .entry(id)
            .or_default();
        entry.draft.clear();
        entry.draft.push_str(text);
        entry.at = at;
        self.trim_sessions(db);
    }

    /// 发出去 / 被代码清空之后：草稿没了，但**快照留着**（那不是「发出去了」）。
    pub(crate) fn clear_draft(&mut self, db: &str, id: i64, at: u64) {
        self.set_draft(db, id, "", at);
    }

    /// 存一份快照。同一段文字连着存两次没意义（去重），再按条数 + 字节收一次。
    pub(crate) fn push_snap(&mut self, db: &str, id: i64, text: &str, at: u64) {
        if text.trim().is_empty() {
            return;
        }
        if self.snaps(db, id).first().is_some_and(|s| s.text == text) {
            return;
        }
        let entry = self
            .db
            .entry(db.to_string())
            .or_default()
            .entry(id)
            .or_default();
        entry.snaps.insert(
            0,
            Snap {
                text: text.to_string(),
                at,
            },
        );
        entry.at = at;
        // 条数上限。
        entry.snaps.truncate(KEEP_SNAPS);
        // 字节上限：从最新往旧数，超了就把更旧的丢光（`retain` 保序）。
        let mut total = 0usize;
        entry.snaps.retain(|s| {
            total += s.text.len();
            total <= SNAP_BYTES
        });
        self.trim_sessions(db);
    }

    /// 某库内「最近一次编辑过的那条草稿」（启动时恢复它）。只认**非空**草稿。
    /// **只看这一个库**：否则一启动就把别的库的草稿填进输入框（串库）。
    pub(crate) fn latest(&self, db: &str) -> Option<(i64, &str)> {
        self.db
            .get(db)?
            .iter()
            .filter(|(_, e)| !e.draft.is_empty())
            .max_by_key(|(_, e)| e.at)
            .map(|(id, e)| (*id, e.draft.as_str()))
    }

    /// 某库的会话数超上限就只留最近写过的。`retain` 之后还是可能略多，无所谓 —— 下一轮再收。
    fn trim_sessions(&mut self, db: &str) {
        let Some(map) = self.db.get_mut(db) else {
            return;
        };
        if map.len() <= KEEP_SESSIONS {
            return;
        }
        let mut all: Vec<(i64, u64)> = map.iter().map(|(k, e)| (*k, e.at)).collect();
        all.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        all.truncate(KEEP_SESSIONS);
        let keep: std::collections::HashSet<i64> = all.into_iter().map(|(id, _)| id).collect();
        map.retain(|id, _| keep.contains(id));
    }

    // ── 可测的两步（不碰真实路径）────────────────────────────────

    /// 读文件。遇到旧形状（v1 `{v:1,sessions:{…}}` 或裸 `{id:{…}}`）会按 default 领养
    /// 并原子写回 v2 —— 所以对旧文件有一次性迁移副作用；对新 / 坏文件无副作用。
    pub(crate) fn load_from(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Store::default();
        };
        let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
            log::warn!("草稿文件不是 json，这次当没有：{}", path.display());
            return Store::default();
        };
        // 版本位：旧形状未必有 `v`（按 0 算）；`v > VERSION` 是将来格式 —— **只读不写回**，
        // 免得把不认识的字段抹掉（口径同 `outbox.rs`）。
        let v = root.get("v").and_then(|v| v.as_u64()).unwrap_or(0);
        if v != VERSION {
            log::warn!("drafts.json 版本位是 {v}（认得的是 {VERSION}），按认得的字段尽量读");
        }
        // 新形状：{"v":2,"dbs":{db:{id:Entry}}}。带了 `dbs` 就按它读，**不写回**。
        if let Some(dbs) = root.get("dbs").and_then(|d| d.as_object()) {
            let mut store = Store::default();
            for (db, ids) in dbs {
                let Some(ids) = ids.as_object() else {
                    continue;
                };
                let per = insert_entries(ids, db);
                if !per.is_empty() {
                    store.db.insert(db.clone(), per);
                }
            }
            let dbs: Vec<String> = store.db.keys().cloned().collect();
            for db in dbs {
                store.trim_sessions(&db);
            }
            return store;
        }
        // 旧形状：带外壳 `{"v":1,"sessions":{…}}` 或裸 `{"<id>":{…}}` → default 领养。
        let raw = root.get("sessions").cloned().unwrap_or(root);
        let mut store = Store::default();
        let db = crate::local_store::DEFAULT_DB;
        if let Some(map) = raw.as_object() {
            let per = insert_entries(map, db);
            if !per.is_empty() {
                store.db.insert(db.to_string(), per);
            }
        }
        store.trim_sessions(db);
        // **读旧 → 写新（原子 rename）**。只对**更旧**的版本写回：`v >= VERSION` 只读不写。
        // 幂等：写回后 v == VERSION，下次不再进来。
        if v < VERSION {
            if let Err(e) = store.save_to(path) {
                log::warn!("drafts.json 迁移写回失败（不影响草稿，下次再试）：{e}");
            }
        }
        store
    }

    pub(crate) fn save_to(&self, path: &Path) -> Result<(), String> {
        let mut file = File {
            v: VERSION,
            dbs: std::collections::BTreeMap::new(),
        };
        for (db, sessions) in &self.db {
            let mut per: std::collections::BTreeMap<String, EntryJson> =
                std::collections::BTreeMap::new();
            for (id, entry) in sessions {
                if entry.draft.is_empty() && entry.snaps.is_empty() {
                    continue;
                }
                per.insert(
                    id.to_string(),
                    EntryJson {
                        at: entry.at,
                        draft: entry.draft.clone(),
                        snaps: entry
                            .snaps
                            .iter()
                            .map(|s| SnapJson {
                                at: s.at,
                                text: s.text.clone(),
                            })
                            .collect(),
                    },
                );
            }
            if !per.is_empty() {
                file.dbs.insert(db.clone(), per);
            }
        }
        let text = serde_json::to_string(&file).map_err(|e| format!("序列化失败：{e}"))?;
        // **tmp + rename**：写一半崩了，盘上还是上一份完整的。这一步与 `outbox.rs`
        // 共用 `local_store::write_atomic`（评审 2026-12-05：同一段代码不许写两遍）。
        crate::local_store::write_atomic(path, &text)
    }
}

/// 把一个 `{id: EntryJson}` 对象解成 `id → Entry`；某一条坏了只丢那一条，不废整份。
/// 两个形状（v2 的每库 / v1 裸 map）共用这一段，只差外面套不套一层库。
fn insert_entries(
    ids: &serde_json::Map<String, serde_json::Value>,
    db: &str,
) -> std::collections::HashMap<i64, Entry> {
    let mut per: std::collections::HashMap<i64, Entry> = std::collections::HashMap::new();
    for (key, value) in ids {
        let Ok(id) = key.parse::<i64>() else {
            log::warn!("草稿里有个不认识的会话键「{key}」，跳过");
            continue;
        };
        let entry = match serde_json::from_value::<EntryJson>(value.clone()) {
            Ok(entry) => entry,
            Err(e) => {
                log::warn!("库 {db} 会话 {id} 的草稿读不动，只丢这一条：{e}");
                continue;
            }
        };
        if entry.draft.is_empty() && entry.snaps.is_empty() {
            continue;
        }
        per.insert(id, entry.into_entry());
    }
    per
}

// ── 纯函数：判定 / 采样 / 切会话 / 面板文案 ─────────────────────────

/// 现在该不该把草稿写盘。
///
/// `dirty` = 有没写盘的改动；`since_last` = 距上次写盘多久（`None` = 这个进程还没写过）。
/// 返回 `false` 时调用方要**记着**（起一个 `FLUSH_EVERY` 的定时器补尾），不能直接丢 ——
/// 丢的话「打完最后一个字就关窗」会少几个字。
pub(crate) fn should_flush(dirty: bool, since_last: Option<Duration>) -> bool {
    dirty && since_last.is_none_or(|d| d >= FLUSH_EVERY)
}

/// 该不该给 `before` 存一份快照（`after` 是刚变成的样子）。
///
/// - 清空（`after` 只剩空白，而 `before` 有 4 个字以上）→ 是。这是最典型的误删；
/// - 从编辑点往后丢掉 ≥ `BIG_EDIT` 字节 → 是（回删一整段、全选后重写、粘贴覆盖）；
/// - 在末尾继续打字 → 不是（`Ctrl+Z` 就够了，而且每打一句都存反而把真快照挤掉）。
///
/// **发送之后清空不走这里**：那是「发出去了」，不是误删（见 `app::send`）。
pub(crate) fn should_snapshot(before: &str, after: &str) -> bool {
    if before.trim().is_empty() {
        return false;
    }
    if after.trim().is_empty() {
        return before.trim().chars().count() >= MIN_SNAP_CHARS;
    }
    before.len().saturating_sub(common_prefix_len(before, after)) >= BIG_EDIT
}

/// 两个字符串从前往后一样的**字节**数（按字符边界走，别切出半个汉字）。
fn common_prefix_len(a: &str, b: &str) -> usize {
    let mut n = 0;
    for (x, y) in a.chars().zip(b.chars()) {
        if x != y {
            break;
        }
        n += x.len_utf8();
    }
    n
}

/// 一次采样：把「输入框现在是这样」记成 `db` 库里这个会话的草稿，顺便判要不要留快照。
/// 返回 `true` = 存了一份快照（调用方可以据此说一句话 / 重画面板）。
pub(crate) fn sample(
    store: &mut Store,
    db: &str,
    id: i64,
    before: &str,
    after: &str,
    at: u64,
) -> bool {
    let snap = should_snapshot(before, after);
    if snap {
        store.push_snap(db, id, before, at);
    }
    store.set_draft(db, id, after, at);
    snap
}

/// 切会话：把 `text`（输入框里那段，属于 `from`）存回 `db` 库的**旧会话**，返回新会话
/// 该填回输入框的文字。
///
/// 纯内存、不落盘 —— 写盘由调用方按 400ms 节流做。`from` 是 `None`（还没归过账）
/// 时不存，这样「启动时恢复的那条草稿」不会被错记到别的会话头上。
/// `from == to` 时也照存：那一段正属于它，写完 `filled` 就等于 `text`，输入框一个字不动。
pub(crate) fn switch(
    store: &mut Store,
    db: &str,
    from: Option<i64>,
    to: i64,
    text: &str,
    at: u64,
) -> String {
    if let Some(from) = from {
        store.set_draft(db, from, text, at);
    }
    store.draft(db, to).to_string()
}

/// 快照在面板里那一行的摘要：跳过空行，取第一行有字的，把连续的空白压成一个空格
/// （换行/多行草稿挤成一行才放得下），超过 `max_chars` 截断加省略号。
pub(crate) fn summary(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let mut out: String = line.chars().take(max_chars).collect();
    if line.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// 字数（按字符算：中文一个字算一个，不按字节 —— 用户眼里的「多少字」）。
pub(crate) fn char_count(text: &str) -> usize {
    text.chars().count()
}

/// 相对时间。只到「天」这一档：草稿不是日志，精确到秒没人看。
pub(crate) fn ago(at: u64, now: u64) -> String {
    let d = now.saturating_sub(at);
    match d {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", d / 60),
        3600..=86_399 => format!("{} 小时前", d / 3600),
        _ => format!("{} 天前", d / 86_400),
    }
}

#[cfg(test)]
mod tests {
    // 只取需要的名字：`use super::*` 会把宏再展开一层（见 `theme.rs` 里那条注释）。
    use super::{
        BIG_EDIT, KEEP_SESSIONS, KEEP_SNAPS, SNAP_BYTES, Store, ago, char_count,
        should_flush, should_snapshot, summary, switch,
    };
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    const DB: &str = "default";

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nousdesk-draft-store-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("nested").join("drafts.json")
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    // ── 落盘 / 读回 ────────────────────────────────────────────

    #[test]
    fn 存取往返_草稿和快照都在() {
        let path = tmp("roundtrip");
        let mut store = Store::default();
        store.set_draft(DB, 2, "半句话", 1_700_000_000);
        // 按时间先后存：后存的就是更新的那一份（面板里排在最上面）。
        store.push_snap(DB, 2, "更旧的一段", 1_700_000_010);
        store.push_snap(DB, 2, "整段旧草稿", 1_700_000_050);
        store.save_to(&path).unwrap();

        let back = Store::load_from(&path);
        assert_eq!(back.draft(DB, 2), "半句话");
        let snaps = back.snaps(DB, 2);
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].text, "整段旧草稿", "最新的在前");
        assert_eq!(snaps[0].at, 1_700_000_050);
        assert_eq!(snaps[1].text, "更旧的一段");
        assert_eq!(back.draft(DB, 999), "", "没有的会话回空串");
        assert!(back.snaps(DB, 999).is_empty());
    }

    /// 写完盘上只能是**完整的一份**：tmp 是中间物，不能留下来。
    #[test]
    fn 写盘之后不留_tmp() {
        let path = tmp("atomic");
        let mut store = Store::default();
        store.set_draft(DB, 7, "x", 1);
        store.save_to(&path).unwrap();
        let tmp_file = path.with_extension("json.tmp");
        assert!(!tmp_file.exists(), "tmp 没被 rename 走");
        assert!(read(&path).contains("\"7\""));
        // 再写一次也不该炸（覆盖旧的那一份）。
        store.set_draft(DB, 7, "y", 2);
        store.save_to(&path).unwrap();
        assert_eq!(Store::load_from(&path).draft(DB, 7), "y");
    }

    #[test]
    fn 没文件或者写坏了都回空表() {
        assert_eq!(Store::load_from(&tmp("missing")).draft(DB, 1), "");

        let path = tmp("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ 这不是 json").unwrap();
        assert_eq!(Store::load_from(&path).draft(DB, 1), "");
    }

    /// 混进一条坏数据不能把整份草稿废掉（手改过、别的版本写过都可能）。
    #[test]
    fn 坏掉的单条只丢那一条() {
        let path = tmp("mixed");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // 旧形状（v1）：会按 default 领养。
        std::fs::write(
            &path,
            r#"{"v":1,"sessions":{
                "14":{"at":10,"draft":"好的那条","snaps":[]},
                "坏键":{"at":10,"draft":"x"},
                "15":{"at":11,"draft":12345},
                "16":{"at":12,"draft":"另一条好的","snaps":[{"at":9,"text":"旧"}]}
            }}"#,
        )
        .unwrap();
        let back = Store::load_from(&path);
        assert_eq!(back.draft(DB, 14), "好的那条");
        assert_eq!(back.draft(DB, 16), "另一条好的");
        assert_eq!(back.snaps(DB, 16)[0].text, "旧");
        assert_eq!(back.draft(DB, 15), "", "类型不对的那条丢掉");
    }

    // ── 上限 ──────────────────────────────────────────────────

    #[test]
    fn 快照按条数封顶_最新的留下() {
        let mut store = Store::default();
        for i in 0..(KEEP_SNAPS + 5) {
            store.push_snap(DB, 3, &format!("第 {i} 份"), i as u64);
        }
        let snaps = store.snaps(DB, 3);
        assert_eq!(snaps.len(), KEEP_SNAPS);
        assert_eq!(snaps[0].text, format!("第 {} 份", KEEP_SNAPS + 4));
        assert!(
            !snaps.iter().any(|s| s.text == "第 0 份"),
            "最旧的被挤掉"
        );
    }

    #[test]
    fn 快照按字节封顶_不留下旧的大块() {
        let mut store = Store::default();
        // 每份正好 SNAP_BYTES/2 字节：两份刚好装下，第三份就把最旧的挤掉。
        let chunk = "a".repeat(SNAP_BYTES / 2);
        store.push_snap(DB, 4, &chunk, 1);
        store.push_snap(DB, 4, &chunk, 2);
        store.push_snap(DB, 4, &chunk, 3);
        let total: usize = store.snaps(DB, 4).iter().map(|s| s.text.len()).sum();
        assert!(total <= SNAP_BYTES, "总字节超了：{total}");
        assert!(!store.snaps(DB, 4).is_empty(), "最新那份得留下");
    }

    #[test]
    fn 同一段文字连着存两次只留一份() {
        let mut store = Store::default();
        store.push_snap(DB, 5, "一样的", 1);
        store.push_snap(DB, 5, "一样的", 2);
        assert_eq!(store.snaps(DB, 5).len(), 1);
        assert_eq!(store.snaps(DB, 5)[0].text, "一样的");
        assert_eq!(store.snaps(DB, 5)[0].at, 1, "留的是第一次那份");
    }

    #[test]
    fn 会话数超上限只留最近的() {
        let mut store = Store::default();
        for i in 0..(KEEP_SESSIONS as i64 + 10) {
            store.set_draft(DB, i, "草稿", i as u64);
        }
        assert_eq!(store.draft(DB, 0), "", "最老的被挤掉");
        assert_eq!(store.draft(DB, KEEP_SESSIONS as i64 + 9), "草稿", "最新的还在");
    }

    // ── 快照判定（纯函数）──────────────────────────────────────

    #[test]
    fn 在末尾接着打字不算误删() {
        assert!(!should_snapshot("帮我写", "帮我写周报"));
        assert!(!should_snapshot("帮我写周报", "帮我写周报，按项目分组"));
        assert!(!should_snapshot("", "第一句"));
    }

    #[test]
    fn 清空算误删() {
        assert!(should_snapshot("一段有意义的草稿", ""));
        assert!(should_snapshot("一段有意义的草稿", "   \n  "), "只剩空白也算清空");
        assert!(!should_snapshot("a", ""), "一个字删掉不值得留快照");
        assert!(!should_snapshot("   ", ""));
    }

    #[test]
    fn 一次丢掉一大截算大改写() {
        let before = "帮我把这份周报再压缩成三句话，重点保留部署相关的";
        // 回删到只剩三个字：丢掉的远超阈值。
        assert!(should_snapshot(before, "帮我"));
        // 全选后重写成另一段（长度差不多，但从头就不一样了）。
        assert!(should_snapshot(before, "另外帮我排一下下周的发布计划"));
        // 只删掉两个字：不算。
        let short = format!("{before}啊");
        assert!(!should_snapshot(&short, before));
        // 阈值边界：正好丢掉 BIG_EDIT 字节 → 算。
        let head = "H";
        let tail = "ab".repeat(BIG_EDIT / 2);
        assert!(should_snapshot(&format!("{head}{tail}"), head));
    }

    // ── 节流（纯函数）──────────────────────────────────────────

    #[test]
    fn 节流_没改动就不写_第一次马上就写_之后等够间隔() {
        assert!(!should_flush(false, None), "没改动凭什么写盘");
        assert!(should_flush(true, None), "这个进程还没写过，第一次立刻写");
        assert!(!should_flush(true, Some(Duration::from_millis(100))));
        assert!(should_flush(true, Some(Duration::from_millis(400))));
        assert!(should_flush(true, Some(Duration::from_secs(30))));
    }

    // ── 切会话 ────────────────────────────────────────────────

    #[test]
    fn 切会话_旧文本存回旧会话_新会话的草稿被捞出来() {
        let mut store = Store::default();
        store.set_draft(DB, 1, "一号的半句话", 10);
        let got = switch(&mut store, DB, Some(9), 1, "在九号这边打的字", 20);
        assert_eq!(got, "一号的半句话");
        assert_eq!(store.draft(DB, 9), "在九号这边打的字");
        assert_eq!(store.draft(DB, 1), "一号的半句话", "捞出来的那条不该被覆盖");
    }

    #[test]
    fn 切会话_还没归过账时不乱存() {
        let mut store = Store::default();
        let got = switch(&mut store, DB, None, 3, "启动时恢复的那段", 5);
        assert_eq!(got, "", "三号还没草稿");
        assert_eq!(store.draft(DB, 3), "", "不能把它记到三号头上");
        assert_eq!(store.latest(DB), None, "什么都没存");
    }

    #[test]
    fn 切到同一条会话_输入框那段照记一遍_返回的还是它自己() {
        let mut store = Store::default();
        store.set_draft(DB, 2, "本来的", 1);
        // 输入框里现在是他刚改过的版本：同一条会话以输入框为准，不该被旧草稿顶掉。
        assert_eq!(switch(&mut store, DB, Some(2), 2, "改过的", 2), "改过的");
        assert_eq!(store.draft(DB, 2), "改过的");
    }

    // ── 采样（快照 + 草稿一起）────────────────────────────────

    #[test]
    fn 采样_清空时留快照_接着打字不留() {
        let mut store = Store::default();
        assert!(!super::sample(&mut store, DB, 1, "帮我写", "帮我写周报", 10));
        assert!(store.snaps(DB, 1).is_empty());
        assert_eq!(store.draft(DB, 1), "帮我写周报");

        assert!(super::sample(&mut store, DB, 1, "帮我写周报", "", 11));
        assert_eq!(store.snaps(DB, 1)[0].text, "帮我写周报", "存的是**旧**内容");
        assert_eq!(store.snaps(DB, 1)[0].at, 11);
        assert_eq!(store.draft(DB, 1), "");
    }

    /// 启动时恢复「最近编辑过的那条」：只认非空草稿，按 `at` 取最新。
    #[test]
    fn 最近一条草稿() {
        let mut store = Store::default();
        store.set_draft(DB, 1, "早的", 100);
        store.set_draft(DB, 2, "晚的", 200);
        store.set_draft(DB, 3, "", 300); // 刚清空的那条不算「有草稿」
        assert_eq!(store.latest(DB), Some((2, "晚的")));
    }

    // ── 库维度（Desk#105）─────────────────────────────────────

    /// **两库同 id 草稿不串**：同一个会话 id 在两个库各存各的草稿。
    #[test]
    fn 两库同id草稿不串() {
        let path = tmp("two-dbs");
        let mut store = Store::default();
        store.set_draft("default", 5, "默认库的半句", 100);
        store.set_draft("work", 5, "工作库的半句", 200);
        store.save_to(&path).unwrap();

        let back = Store::load_from(&path);
        assert_eq!(back.draft("default", 5), "默认库的半句");
        assert_eq!(back.draft("work", 5), "工作库的半句");
    }

    /// `latest()` 只看指定库：另一库更新的草稿不该被捞到本库头上。
    #[test]
    fn latest只在本库找() {
        let mut store = Store::default();
        store.set_draft("default", 1, "默认库旧的", 100);
        store.set_draft("work", 2, "工作库更新的", 900);
        assert_eq!(store.latest("default"), Some((1, "默认库旧的")));
        assert_eq!(store.latest("work"), Some((2, "工作库更新的")));
    }

    /// **旧文件升级后原样可用**：v1 单库 → default 领养 + 写回 v2；重跑不重复。
    #[test]
    fn 旧单库迁移_default领养且幂等() {
        let path = tmp("migrate");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"v":1,"sessions":{"14":{"at":10,"draft":"老草稿","snaps":[{"at":9,"text":"旧快照"}]}}}"#,
        )
        .unwrap();

        let first = Store::load_from(&path);
        assert_eq!(first.draft("default", 14), "老草稿");
        assert_eq!(first.snaps("default", 14)[0].text, "旧快照");
        // 盘上已是 v2。
        let disk: serde_json::Value =
            serde_json::from_str(&read(&path)).unwrap();
        assert_eq!(disk["v"], 2);
        assert_eq!(disk["dbs"]["default"]["14"]["draft"], "老草稿");

        // 重跑幂等：内容不变、条数不重复。
        let second = Store::load_from(&path);
        assert_eq!(second.draft("default", 14), "老草稿");
        assert_eq!(second.snaps("default", 14).len(), 1);
    }

    /// 裸 `{id:{…}}`（更老的形状，没外壳）也按 default 领养。
    #[test]
    fn 裸map迁移到default() {
        let path = tmp("bare");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"7":{"at":5,"draft":"裸形状","snaps":[]}}"#).unwrap();
        let back = Store::load_from(&path);
        assert_eq!(back.draft("default", 7), "裸形状");
    }

    /// **未来版本（`v > VERSION`）只读不写回**：认得的字段尽量读，但盘上字节一个都不许变
    /// —— 否则 v3+ 多出来的字段会被当成 v1 领养、覆写成 v2 抹掉（丢字段）。
    #[test]
    fn 未来版本只读不写回_盘上字节不变() {
        let path = tmp("future");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // v99 + 裸 map：不认版本的话会被当 v1 领养并写回 v2，`future` 字段就没了。
        let original = r#"{"v":99,"7":{"at":5,"draft":"未来格式","snaps":[]},"future":"别抹掉"}"#;
        std::fs::write(&path, original).unwrap();

        let back = Store::load_from(&path);
        assert_eq!(back.draft("default", 7), "未来格式", "认得的老字段尽量读");
        assert_eq!(read(&path), original, "v > VERSION 只读，盘上字节不变");
    }

    // ── 面板文案 ──────────────────────────────────────────────

    #[test]
    fn 摘要取第一行有字的_压空白_超长截断() {
        assert_eq!(summary("帮我把周报压缩成三句话", 40), "帮我把周报压缩成三句话");
        assert_eq!(summary("\n\n  第一行   有字  \n第二行", 40), "第一行 有字");
        assert_eq!(summary("一二三四五六", 4), "一二三四…");
        assert_eq!(summary("   \n\n ", 10), "");
    }

    #[test]
    fn 字数按字符算() {
        assert_eq!(char_count("帮我写周报"), 5);
        assert_eq!(char_count("hello"), 5);
        assert_eq!(char_count(""), 0);
    }

    #[test]
    fn 相对时间() {
        let at = 1_700_000_000;
        assert_eq!(ago(at, at), "刚刚");
        assert_eq!(ago(at, at + 59), "刚刚");
        assert_eq!(ago(at, at + 60), "1 分钟前");
        assert_eq!(ago(at, at + 3 * 60), "3 分钟前");
        assert_eq!(ago(at, at + 7200), "2 小时前");
        assert_eq!(ago(at, at + 3 * 86_400), "3 天前");
        // 时钟往回跳（文件比现在还新）不许出负数。
        assert_eq!(ago(at + 100, at), "刚刚");
    }
}
