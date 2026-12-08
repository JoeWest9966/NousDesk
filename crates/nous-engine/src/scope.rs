//! 库维度（Desk#106）：scoped 路径的**唯一拼装点**。
//!
//! 引擎 Nous#177 在 `/v1/databases/:db/*` 下挂了会话语义那一批端点，旧路径
//! （`/v1/sessions`、`/v1/stats/*` …）是 `default` 库的**薄别名**，逐字节等价。
//! Desk 不做双写：一个请求只打一条路径。
//!
//! 三条边界：
//!
//! 1. **库 id 是客户端显式状态**（`EngineClient::with_db` 等）。不从回包猜、不缓存在协议层。
//! 2. **路径模板仍以别名（canonical）形式登记在 `CLIENT_PATHS`**。引擎明说 scoped 路由是
//!    运行期多挂的一份、**不进 `/v1/_routes`**（Nous#177），所以 `routes.json` 夹具与漂移
//!    清单里不该出现它们；scoped 形状只由这里从 canonical 模板派生（[`scoped_template`]）。
//! 3. `default` 库走旧别名（[`DEFAULT_DB`]）：能力门（Desk#107）落地前，老引擎没有
//!    scoped 路由，显式打 `/v1/databases/default/*` 会 404，而 404 长得像「库不存在」。
//!    等价性由引擎侧钉住，所以别名不是降级。
//!
//! `:db` 的两种负向由引擎原样回：库不在清单 → **404**；库在清单里但没打开 → **503**。
//! 协议层只透传 status，不把 503 折叠成 404（`wire.md`「多库」）。

/// 引擎侧固定的默认库 id（`wire.md`「多库」）。显示名随便改，它不参与路径。
pub const DEFAULT_DB: &str = "default";

/// scoped 前缀里那一段（`/v1/<这里>/<db>/...`）。
const SCOPED_SEGMENT: &str = "databases";

/// 会话语义、**按库区分**的路径家族（`/v1/` 后的第一段）。
///
/// 这张表照引擎 `plugins::per_db_routing_routes()` 抄：`data_data_manager`（stats）+
/// `data_archive` + `nous_sessions` + `trigger_core` + 宿主侧的 `POST .../messages`。
/// 设备 / 能力 / 模型 / 元素 / 私库 / 预设 / 组合 / 扩展 / 机器 / 目录这些**全局件**
/// 不在这里 —— 它们不按库乘，带库打过去只会 404。
const SCOPED_FAMILIES: &[&str] = &[
    "sessions",
    "tasks",
    "unread",
    "origins",
    "read",
    "selection",
    "search",
    "resources",
    "stats",
    "archive",
    "triggers",
    "trigger-projects",
];

/// 库 id 的合法字符集，照引擎 `wire.md`「库生命周期」钉：
/// 小写字母 / 数字 / `-` / `_`，非空，不以 `.` 开头。
///
/// **不能靠 URL-encode 兜底**：`Url::join` 按 WHATWG 规范把 `%2E%2E` 也当 `..` 折段，
/// `v1/databases/../sessions` 会静默折回 `v1/sessions` —— 库维度就这么丢了。
/// 所以不合法的 id 在发请求**之前**就拒掉（400），不留「拼出来看着像成功」的缝。
pub fn valid_db(db: &str) -> bool {
    !db.is_empty()
        && !db.starts_with('.')
        && db
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

/// 把路径拆成「第一段 + 其余」。`path` 可以带前导 `/` 与 query。
fn split_root(path: &str) -> (&str, &str) {
    let trimmed = path.trim_start_matches('/');
    match trimmed.split_once('/') {
        Some((root, rest)) => (root, rest),
        None => (trimmed, ""),
    }
}

/// 这条 canonical 路径属不属于按库区分的那一批。
///
/// 看 `v1/` 之后的**第一段**（`sessions` / `stats` / …），不看 method：同一条路径的
/// 读写落在同一份库视图里。
pub fn is_scoped(path: &str) -> bool {
    let (_, rest) = split_root(path);
    rest.split('/')
        .next()
        .is_some_and(|family| SCOPED_FAMILIES.contains(&family))
}

/// 路径是不是**已经**是 scoped 形状（`/v1/databases/...`）。
pub fn is_already_scoped(path: &str) -> bool {
    let (root, rest) = split_root(path);
    root == "v1" && rest.split('/').next() == Some(SCOPED_SEGMENT)
}

/// `v1/sessions` → `v1/databases/<db>/sessions`（保留 query 与前导 `/`）。
///
/// 已经是 scoped 形状的原样返回（幂等，别把 `databases` 再套一层）。
/// **不做 id 校验**：调用方走 [`checked`]（客户端都在 `url()` 里走它）。
pub fn scoped(path: &str, db: &str) -> String {
    if is_already_scoped(path) {
        return path.to_string();
    }
    let leading = if path.starts_with('/') { "/" } else { "" };
    let (root, rest) = split_root(path);
    if rest.is_empty() {
        format!("{leading}{root}/{SCOPED_SEGMENT}/{db}")
    } else {
        format!("{leading}{root}/{SCOPED_SEGMENT}/{db}/{rest}")
    }
}

/// 校验库 id 后再拼：不合法就回一句人话（调用方翻成自己的 400 错误）。
pub fn checked(path: &str, db: &str) -> Result<String, String> {
    if !valid_db(db) {
        return Err(format!(
            "库 id 不合法：{db:?}（只允许小写字母 / 数字 / - / _，且不得以 . 开头）"
        ));
    }
    Ok(scoped(path, db))
}

/// 同 [`scoped`]，但库 id 留成 `{db}` 占位：给 Desk#107 的路径登记 / 能力探针对齐用。
///
/// 只由 canonical 模板派生 —— 不手写第二张 scoped 路径表（否则改一处漏一处）。
/// 占位符**不过** [`scoped`] 的路径段编码（它会把 `{` / `}` 编掉）。
pub fn scoped_template(path: &str) -> String {
    if is_already_scoped(path) {
        return path.to_string();
    }
    let leading = if path.starts_with('/') { "/" } else { "" };
    let (root, rest) = split_root(path);
    if rest.is_empty() {
        format!("{leading}{root}/{SCOPED_SEGMENT}/{{db}}")
    } else {
        format!("{leading}{root}/{SCOPED_SEGMENT}/{{db}}/{rest}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 会话面所有家族都要前缀；全局件一条都不许动。
    ///
    /// 家族看的是 `v1/` **之后**的第一段（`v1` 是根，不是家族）。
    #[test]
    fn only_conversation_families_are_scoped() {
        for path in [
            "v1/sessions",
            "v1/sessions/7/entries",
            "v1/sessions/7/events",
            "v1/tasks/t-1/signal",
            "v1/unread",
            "v1/origins",
            "v1/read/7",
            "v1/selection",
            "v1/search",
            "v1/resources/abc",
            "v1/stats/usage",
            "v1/archive",
            "v1/archive/7/restore",
            "v1/triggers",
            "v1/trigger-projects/files",
        ] {
            assert!(is_scoped(path), "{path} 该按库");
        }
        for path in [
            "v1/device",
            "v1/capabilities",
            "v1/models",
            "v1/default",
            "v1/elements",
            "v1/presets/skills",
            "v1/extensions",
            "v1/repos/skills/status",
            "v1/machines",
            "v1/fs/dirs",
            "v1/combos/skills",
            "v1/plugins/skills/readme",
            "v1/modules/graph",
        ] {
            assert!(!is_scoped(path), "{path} 是全局件，不许按库");
        }
    }

    /// 前缀插在 `v1` 之后，query 原样留在末尾。
    #[test]
    fn scoping_inserts_the_database_after_v1() {
        assert_eq!(scoped("v1/sessions", "work"), "v1/databases/work/sessions");
        assert_eq!(
            scoped("/v1/sessions/7/entries", "work"),
            "/v1/databases/work/sessions/7/entries"
        );
        assert_eq!(
            scoped("v1/stats/usage?group_by=day", "work"),
            "v1/databases/work/stats/usage?group_by=day"
        );
        assert_eq!(
            scoped("v1/sessions?limit=5", "db-1"),
            "v1/databases/db-1/sessions?limit=5"
        );
    }

    /// 已经 scoped 的原样返回：别把 `databases` 套第二层。
    #[test]
    fn scoping_is_idempotent() {
        let once = scoped("v1/sessions", "work");
        assert_eq!(scoped(&once, "work"), once);
        assert_eq!(scoped(&once, "other"), once);
    }

    /// 库 id 只认引擎那套字符集；不合法的**发请求之前**就拒掉。
    ///
    /// `a/b` / `..` / `Work` / 空串都会把路径拼成另一个意思（或折段），不许 encode 兜底。
    #[test]
    fn a_hand_edited_database_id_is_refused_before_the_request() {
        for bad in ["a/b", "..", ".hidden", "Work", "", "a b", "工"] {
            assert!(!valid_db(bad), "{bad:?} 不该放行");
            assert!(
                checked("v1/sessions", bad).is_err(),
                "{bad:?} 该在拼路径前拒掉"
            );
        }
        for good in ["work", "db-1", "a_b", DEFAULT_DB] {
            assert!(valid_db(good), "{good:?} 是合法库 id");
            assert_eq!(
                checked("v1/sessions", good).unwrap(),
                format!("v1/databases/{good}/sessions")
            );
        }
        let templ = scoped_template("v1/sessions");
        assert_eq!(templ, "v1/databases/{db}/sessions");
    }

    /// 默认库 id 就是引擎钉住的那一个，别在调用点再写字面量。
    #[test]
    fn the_default_database_id_is_the_one_the_engine_pins() {
        assert_eq!(DEFAULT_DB, "default");
    }
}
