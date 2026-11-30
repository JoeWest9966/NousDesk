//! 触发器详情里的「发布历史 + 一键回滚」—— **纯逻辑那一半**（Desk#37）。
//!
//! 为什么不写在 `triggers.rs` 里：那边 `State` 带一堆 GPUI `Entity`，`#[test]` 一展开
//! 就撞递归上限（`坑.md` 68）。这里只认 `TriggerHistory` / `TriggerHistoryEntry` 与几个
//! 数字，不认 `Context` / `Entity` —— 选中、确认屏、回滚三态、当前版判定、参数 diff
//! 全在这里能被 `#[test]` 直接钉住；`triggers.rs` 只负责把这里的结果画出来。
//!
//! 三条不许越线：
//! 1. 顺序是引擎的（从新到旧），这里**不重排**；
//! 2. 影响面（谁会坏、删了哪个参数会不会报错）是引擎的，客户端只画；客户端自己算的
//!    只有「历史条目之间参数的增减」—— 那是两条引擎快照相减，不是猜；
//! 3. 404 / 409 是引擎原文，直接给人看，不美化、不翻译。

use std::time::Instant;

use nous_engine::triggers::{TriggerHistory, TriggerHistoryEntry};

use crate::editor_presets::stamp;

/// 历史表里的一行（已按引擎顺序排好）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    /// 引擎那份递增发布号，回滚时按它定位。
    pub version: i64,
    /// 表里显示的版本号（`v12`）。
    pub label: String,
    pub summary: String,
    /// 那一版落的 git 短哈希；引擎没给就 `—`。
    pub commit: String,
    /// `MM-DD HH:MM`；引擎没给就 `—`。
    pub time: String,
    /// 是不是清单里那一版（徽标「当前」）。
    pub current: bool,
    /// 相对**更旧的那一条**的参数增减，`+1 参数 / −0 参数`。缺快照 → `None`。
    pub delta: Option<String>,
}

/// 回滚这一节的全部状态。整节可以静默收起（拉失败 / 没名字），不影响详情页别的节。
pub(crate) struct History {
    /// 已拉到的历史；`None` = 还没拉到 / 拉失败 —— 这一节整块不画。
    pub data: Option<TriggerHistory>,
    /// 这份历史属于哪个触发器：切到别的触发器时先当没有，别拿上一条的表去显示。
    pub for_name: Option<String>,
    pub loading: bool,
    /// 选中那一行（`data.history` 的下标）。**选中不执行**。
    pub sel: Option<usize>,
    /// 确认屏开着（选了行、点了「回滚到这一版」）。
    pub confirm: bool,
    /// 回滚请求在飞。
    pub busy: bool,
    /// 回滚开始时刻，算「已用 12s」。
    pub started: Option<Instant>,
    /// 结束后那一屏的总用时（秒）。
    pub elapsed: Option<u64>,
    /// 引擎原文（404 / 409 / 网络），留在确认屏上不美化。
    pub err: Option<String>,
}

impl History {
    pub(crate) fn new() -> Self {
        Self {
            data: None,
            for_name: None,
            loading: false,
            sel: None,
            confirm: false,
            busy: false,
            started: None,
            elapsed: None,
            err: None,
        }
    }

    /// 该不该现在去拉一次：同一条已经拉过（哪怕拉失败）就不再自动重试 ——
    /// 否则每一帧 `notify` 都会再发一个请求，引擎 500 的时候就是自己打自己。
    pub(crate) fn should_load(&self, name: &str) -> bool {
        !self.loading && self.for_name.as_deref() != Some(name)
    }

    /// 开始拉。**同一条重拉时保留旧表**（回滚成功后刷新，别让表先空一下再回来）。
    pub(crate) fn begin_load(&mut self, name: &str) {
        self.loading = true;
        if self.for_name.as_deref() != Some(name) {
            self.data = None;
            self.sel = None;
            self.confirm = false;
            self.err = None;
        }
        self.for_name = Some(name.to_string());
    }

    pub(crate) fn loaded(&mut self, name: &str, data: TriggerHistory) {
        self.loading = false;
        self.for_name = Some(name.to_string());
        self.data = Some(data);
        self.err = None;
    }

    /// 拉失败：这一节静默收起（不灰整页），但记住「这条拉过了」，别重试成风暴。
    pub(crate) fn load_failed(&mut self, name: &str) {
        self.loading = false;
        self.for_name = Some(name.to_string());
        self.data = None;
        self.sel = None;
        self.confirm = false;
    }

    /// 点一行：选中、不执行。回滚飞着的时候点了不算。
    pub(crate) fn select(&mut self, index: usize) {
        if self.busy {
            return;
        }
        self.sel = Some(index);
        self.confirm = false;
        self.err = None;
    }

    /// 点「回滚到这一版」：换成确认屏。
    pub(crate) fn ask(&mut self) {
        if self.busy || self.sel.is_none() {
            return;
        }
        self.confirm = true;
        self.err = None;
    }

    /// 确认屏上点「取消」：回到表，选中留着（人可能还想看旁边那版）。
    pub(crate) fn cancel(&mut self) {
        if self.busy {
            return;
        }
        self.confirm = false;
        self.err = None;
    }

    /// 确认屏上点「确认回滚」：请求起飞。
    pub(crate) fn start(&mut self) {
        self.busy = true;
        self.started = Some(Instant::now());
        self.elapsed = None;
        self.err = None;
    }

    /// 失败：**留在确认屏**，引擎原文照贴，版本号和表都不动。
    pub(crate) fn fail(&mut self, message: String) {
        self.busy = false;
        self.elapsed = self.started.take().map(|s| s.elapsed().as_secs());
        self.err = Some(message);
    }

    /// 成功：收起确认屏与选中，等外面刷清单 + 重拉历史。
    pub(crate) fn finish(&mut self) {
        self.busy = false;
        self.elapsed = self.started.take().map(|s| s.elapsed().as_secs());
        self.confirm = false;
        self.sel = None;
        self.err = None;
    }

    /// 关详情 / 切触发器：把这一节清干净，下次打开重新拉。
    pub(crate) fn reset(&mut self) {
        if self.busy {
            return;
        }
        *self = Self::new();
    }

    /// 「已用 12s」那个数：飞着算实时，落下算总用时。
    pub(crate) fn elapsed_secs(&self) -> Option<u64> {
        self.started.map(|s| s.elapsed().as_secs()).or(self.elapsed)
    }

    /// 表里的行（引擎顺序原样）。
    pub(crate) fn rows(&self, item_version: &str) -> Vec<Row> {
        let Some(data) = self.data.as_ref() else {
            return Vec::new();
        };
        rows(&data.history, item_version)
    }

    /// 选中的那一条（回滚的目标）。
    pub(crate) fn target(&self) -> Option<&TriggerHistoryEntry> {
        let data = self.data.as_ref()?;
        data.history.get(self.sel?)
    }

    /// 选中的那行配不配「回滚到这一版」：选中的就是当前版时没有可退的，不给按钮。
    pub(crate) fn actionable(&self, item_version: &str) -> bool {
        let rows = self.rows(item_version);
        rows.get(self.sel.unwrap_or(usize::MAX))
            .is_some_and(|r| !r.current)
    }

    /// 确认屏标题：`回滚 repo-watch 到 v11？`。
    pub(crate) fn confirm_title(&self, name: &str, item_version: &str) -> String {
        let label = self
            .rows(item_version)
            .get(self.sel.unwrap_or(usize::MAX))
            .map(|r| r.label.clone())
            .unwrap_or_default();
        format!("回滚 {name} 到 {label}？")
    }

    /// 确认屏的说明行。**影响面全部来自引擎**：两个版本号 + 提交号来自历史条目，
    /// 参数增减是两条引擎快照相减，文件数是引擎在条目里给的 `files`。
    pub(crate) fn confirm_lines(&self, item_version: &str) -> Vec<String> {
        confirm_lines(self, item_version)
    }
}

/// 把引擎的历史条目变成表里的行。`item_version` 是清单里那一版的号（`v12` / `12`）。
pub(crate) fn rows(entries: &[TriggerHistoryEntry], item_version: &str) -> Vec<Row> {
    let current = current_index(entries, item_version);
    let snapshots: Vec<Option<Vec<String>>> = entries.iter().map(params_snapshot).collect();
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            // 「这一版比上一版多了/少了几个参数」：拿它和更旧的那一条（i+1）比。
            // **没变化就不画**（`None`），别编一行「+0 参数 / −0 参数」—— 那一行不携带
            // 任何信息，还跟「缺快照」长得一样（`wire.md`：不编 +0/−0）。
            let delta = match (snapshots.get(i + 1), snapshots.get(i)) {
                (Some(Some(older)), Some(Some(newer))) => {
                    let (added, removed) = param_delta(older, newer);
                    delta_label(added, removed)
                }
                _ => None,
            };
            Row {
                version: e.version,
                label: format!("v{}", e.version),
                summary: e.summary.clone(),
                commit: e.commit.clone().unwrap_or_else(|| "—".into()),
                time: e
                    .time
                    .as_deref()
                    .map(stamp)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "—".into()),
                current: current == Some(i),
                delta,
            }
        })
        .collect()
}

/// 当前版是哪一条。
///
/// 清单的 `version` 形态不定（`v12` / `12` / 老清单的 `0.1.0`）：能对上就用它；
/// 对不上就认**最新那条**（历史从新到旧，最近一次发布就是当前版）—— 表里那个徽标
/// 不能因为版本号写法变了就整列消失。
fn current_index(entries: &[TriggerHistoryEntry], item_version: &str) -> Option<usize> {
    let want = item_version.trim().trim_start_matches(['v', 'V']);
    if let Ok(n) = want.parse::<i64>()
        && let Some(i) = entries.iter().position(|e| e.version == n)
    {
        return Some(i);
    }
    (!entries.is_empty()).then_some(0)
}

/// 历史条目里引擎给的参数快照（`params`，对象数组或名字数组）。
/// 读不出来就是 `None` —— 不拿摘要人写的字去凑一份 diff。
fn params_snapshot(entry: &TriggerHistoryEntry) -> Option<Vec<String>> {
    // `params` 是类型字段（Nous#117 起）；老回包只把它留在 `extra` 里 → 两处都认。
    let value = entry.params.as_ref().or_else(|| entry.extra.get("params"))?;
    let arr = value.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for it in arr {
        match it {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Object(o) => {
                out.push(o.get("name")?.as_str()?.to_string());
            }
            _ => return None,
        }
    }
    Some(out)
}

/// 两版之间参数名的增减：`(新增, 删除)`。按名字比，顺序无关。
fn param_delta(older: &[String], newer: &[String]) -> (usize, usize) {
    let added = newer.iter().filter(|n| !older.contains(n)).count();
    let removed = older.iter().filter(|n| !newer.contains(n)).count();
    (added, removed)
}

/// 表里那一小枚机器算的徽标：`+1 参数` / `−1 参数`（两边都有就 `+1 参数 / −2 参数`）。
///
/// **零头不写**：`+0 参数 / −0 参数` 是噪声，且和「缺快照不画」混成同一个样子。
fn delta_label(added: usize, removed: usize) -> Option<String> {
    match (added, removed) {
        (0, 0) => None,
        (added, 0) => Some(format!("+{added} 参数")),
        (0, removed) => Some(format!("−{removed} 参数")),
        (added, removed) => Some(format!("+{added} 参数 / −{removed} 参数")),
    }
}

fn confirm_lines(h: &History, item_version: &str) -> Vec<String> {
    let table = h.rows(item_version);
    let Some(target) = h.sel.and_then(|i| table.get(i)) else {
        return Vec::new();
    };
    let current = table.iter().find(|r| r.current);
    let mut out = Vec::new();
    match current.filter(|c| c.version != target.version) {
        Some(c) => out.push(format!(
            "会把当前 {}（{}）覆盖成 {}（{}）",
            c.label, c.commit, target.label, target.commit
        )),
        None => out.push(format!("{} 就是当前版，回滚不会改动文件", target.label)),
    }
    if !target.summary.is_empty() {
        out.push(format!("{} 的摘要：{}", target.label, target.summary));
    }
    // 参数会变成什么样：两条引擎快照相减（当前 → 目标），不猜、不美化。
    if let (Some(cur), Some(entry)) = (current, h.target()) {
        let to = params_snapshot(entry);
        let from = h
            .data
            .as_ref()
            .and_then(|d| d.history.iter().find(|e| e.version == cur.version))
            .and_then(params_snapshot);
        if let (Some(from), Some(to)) = (from, to) {
            let (added, removed) = param_delta(&from, &to);
            let added_names: Vec<&String> = to.iter().filter(|n| !from.contains(n)).collect();
            let removed_names: Vec<&String> = from.iter().filter(|n| !to.contains(n)).collect();
            if added > 0 {
                out.push(format!(
                    "参数会多 {added} 个：{}",
                    join_names(&added_names)
                ));
            }
            if removed > 0 {
                out.push(format!(
                    "参数会少 {removed} 个：{}",
                    join_names(&removed_names)
                ));
            }
            if added == 0 && removed == 0 {
                out.push("参数不变".into());
            }
        }
    }
    if let Some(n) = h
        .target()
        .and_then(|e| e.extra.get("files"))
        .and_then(|f| f.as_array())
        && !n.is_empty()
    {
        out.push(format!("{} 个文件回到旧版本，产物重新 build", n.len()));
    }
    out
}

fn join_names(names: &[&String]) -> String {
    names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" / ")
}

/// 回滚的幂等锚：一次用户动作一个（重放同一串引擎回第一次的回执，`坑.md` 99）。
pub(crate) fn request_id(name: &str, to_version: i64) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("desk-rollback-{name}-v{to_version}-{n}-{}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history() -> TriggerHistory {
        serde_json::from_value(serde_json::json!({
            "history": [
                {"version": 12, "commit": "a91f3c2", "time": "2026-12-04T14:32:11Z",
                 "summary": "新增 mode 参数",
                 "params": [{"name": "repo"}, {"name": "mode"}]},
                {"version": 11, "commit": "7bd0e41", "time": "2026-12-04T11:08:03Z",
                 "summary": "修：空事件时不再重复触发",
                 "params": [{"name": "repo"}],
                 "files": ["src/main.rs", "nous.json"]},
                {"version": 10, "commit": null, "time": null, "summary": ""}
            ]
        }))
        .unwrap()
    }

    fn loaded(sel: Option<usize>) -> History {
        let mut h = History::new();
        h.begin_load("repo-watch");
        h.loaded("repo-watch", history());
        if let Some(i) = sel {
            h.select(i);
        }
        h
    }

    /// 引擎的顺序就是表的顺序（从新到旧），一行都不许自己排。
    #[test]
    fn rows_keep_engine_order() {
        let got = rows(&history().history, "v12");
        assert_eq!(
            got.iter().map(|r| r.version).collect::<Vec<_>>(),
            vec![12, 11, 10]
        );
        assert_eq!(got[0].label, "v12");
    }

    /// 清单版本号写法变了，徽标也不许整列消失：对不上就认最新那条。
    #[test]
    fn current_badge_follows_the_list_version_and_falls_back_to_newest() {
        let got = rows(&history().history, "v12");
        assert!(got[0].current, "v12 是清单里那一版");
        assert!(!got[1].current);

        let got = rows(&history().history, "12");
        assert!(got[0].current, "不带 v 的写法也要认");

        let got = rows(&history().history, "v11");
        assert!(!got[0].current);
        assert!(got[1].current, "回滚到 v11 之后，当前版就是 v11");

        let got = rows(&history().history, "0.1.0");
        assert!(got[0].current, "老清单的 0.1.0 对不上号时认最新那条");

        assert!(rows(&[], "v12").is_empty());
    }

    /// 引擎缺字段时那几格是 `—`，不是空白也不是假时间。
    #[test]
    fn missing_cells_degrade_to_a_dash() {
        let got = rows(&history().history, "v12");
        assert_eq!(got[0].commit, "a91f3c2");
        assert_eq!(got[0].time, "12-04 14:32");
        assert_eq!(got[2].commit, "—");
        assert_eq!(got[2].time, "—");
        assert_eq!(got[2].summary, "");
    }

    /// 参数 diff 是**机器算的**：跟更旧那条的引擎快照比，缺快照就不编。
    #[test]
    fn param_delta_is_machine_computed_from_engine_snapshots() {
        let got = rows(&history().history, "v12");
        assert_eq!(got[0].delta.as_deref(), Some("+1 参数"), "v12 比 v11 多了 mode");
        assert_eq!(got[1].delta, None, "v10 没有快照 → 不编一个 0/0");
        assert_eq!(got[2].delta, None, "最旧那条没有更旧的可以比");

        // 名字数组形态也认（引擎只给名字时）。
        let raw: TriggerHistory = serde_json::from_value(serde_json::json!({
            "history": [
                {"version": 2, "params": ["a"]},
                {"version": 1, "params": ["a", "b"]}
            ]
        }))
        .unwrap();
        let got = rows(&raw.history, "v2");
        assert_eq!(got[0].delta.as_deref(), Some("−1 参数"));

        // 参数没变：一行都不画（`+0 参数 / −0 参数` 是噪声，且和「缺快照」撞脸）。
        let raw: TriggerHistory = serde_json::from_value(serde_json::json!({
            "history": [
                {"version": 2, "params": ["a", "b"]},
                {"version": 1, "params": ["b", "a"]}
            ]
        }))
        .unwrap();
        assert_eq!(rows(&raw.history, "v2")[0].delta, None);
    }

    /// 版本号即使是字符串写法，表也照画（引擎那边两种都收）。
    #[test]
    fn string_versions_parse_and_label_the_same() {
        let raw: TriggerHistory = serde_json::from_value(serde_json::json!({
            "history": [{"version": "12", "summary": "字符串版本"}]
        }))
        .unwrap();
        let got = rows(&raw.history, "v12");
        assert_eq!(got[0].label, "v12");
        assert!(got[0].current);
    }

    /// 确认屏的说明行：版本号 / 提交号 / 文件数全来自引擎，客户端只拼句子。
    #[test]
    fn confirm_lines_carry_engine_facts() {
        let h = loaded(Some(1));
        let lines = h.confirm_lines("v12");
        assert_eq!(lines[0], "会把当前 v12（a91f3c2）覆盖成 v11（7bd0e41）");
        assert_eq!(lines[1], "v11 的摘要：修：空事件时不再重复触发");
        assert_eq!(lines[2], "参数会少 1 个：mode");
        assert_eq!(lines[3], "2 个文件回到旧版本，产物重新 build");
        assert_eq!(h.confirm_title("repo-watch", "v12"), "回滚 repo-watch 到 v11？");
    }

    /// 选中的就是当前版：没有可退的，不给按钮、确认屏也说实话。
    #[test]
    fn selecting_the_current_release_is_not_actionable() {
        let h = loaded(Some(0));
        assert!(!h.actionable("v12"), "当前版不给「回滚到这一版」");
        assert_eq!(
            h.confirm_lines("v12")[0],
            "v12 就是当前版，回滚不会改动文件"
        );

        let h = loaded(Some(1));
        assert!(h.actionable("v12"));
        assert!(!History::new().actionable("v12"), "没选中就不可执行");
    }

    /// 选中 → 确认屏 → 取消：选中留着，人可能还想看旁边那版。
    #[test]
    fn select_then_ask_then_cancel_keeps_the_selection() {
        let mut h = loaded(None);
        h.select(1);
        assert_eq!(h.sel, Some(1));
        assert!(!h.confirm, "选中不执行");

        h.ask();
        assert!(h.confirm);

        h.cancel();
        assert!(!h.confirm);
        assert_eq!(h.sel, Some(1));
    }

    /// 失败留在确认屏，引擎原文照贴，表和版本号都不重置。
    #[test]
    fn failure_stays_on_the_confirm_screen() {
        let mut h = loaded(Some(1));
        h.ask();
        h.start();
        assert!(h.busy);
        assert!(h.started.is_some());

        h.fail("引擎 404：版本 v11 不存在".into());
        assert!(!h.busy);
        assert!(h.confirm, "失败不许把人弹回表里");
        assert_eq!(h.sel, Some(1), "版本号不许丢");
        assert_eq!(h.err.as_deref(), Some("引擎 404：版本 v11 不存在"), "原文透传");
        assert!(h.data.is_some(), "表不重置");
        assert!(h.elapsed_secs().is_some(), "失败也要给总用时");
    }

    /// 成功：确认屏和选中都收起，等外面刷清单。
    #[test]
    fn finish_clears_the_confirm_screen() {
        let mut h = loaded(Some(1));
        h.ask();
        h.start();
        h.finish();
        assert!(!h.busy && !h.confirm);
        assert_eq!(h.sel, None);
        assert_eq!(h.err, None);
        assert!(h.data.is_some(), "历史留着，等重拉回来再换");
    }

    /// 惰性拉一次：同一条拉失败后不再自动重试（否则每帧一个请求），换一条才拉。
    #[test]
    fn should_load_is_lazy_and_does_not_retry_a_failed_name() {
        let mut h = History::new();
        assert!(h.should_load("a"));
        h.begin_load("a");
        assert!(!h.should_load("a"), "飞着的时候不重复发");
        h.load_failed("a");
        assert!(!h.should_load("a"), "拉失败记住这条，不重试成风暴");
        assert!(h.should_load("b"), "换一条才拉");
        assert!(h.data.is_none());
    }

    /// 回滚成功后重拉同一条：旧表先留着，别让表空一下再回来（闪）。
    #[test]
    fn reloading_the_same_name_keeps_the_old_table() {
        let mut h = loaded(None);
        assert!(h.data.is_some());
        h.begin_load("repo-watch");
        assert!(h.data.is_some(), "同一条重拉不先清表");
        h.begin_load("another");
        assert!(h.data.is_none(), "换一条：上一条的表不许挂在新触发器下面");
    }

    /// 幂等锚：带上目标和名字，两次动作不许撞。
    #[test]
    fn request_ids_are_unique_and_name_the_target() {
        let a = request_id("repo-watch", 11);
        let b = request_id("repo-watch", 11);
        assert!(a.contains("repo-watch") && a.contains("v11"), "{a}");
        assert_ne!(a, b, "两次动作两个锚");
    }
}
