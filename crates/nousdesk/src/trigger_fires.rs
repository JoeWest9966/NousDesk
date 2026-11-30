//! 触发器「流水」宽层 —— **纯逻辑那一半**（Desk#65）。
//!
//! 为什么不写在 `triggers.rs` 里：那边 `State` 带一堆 GPUI `Entity`，`#[test]` 一展开
//! 就撞递归上限（`坑.md` 68）。这里只认 `FiresPage` / `FireEntry` / 几个数字，不认
//! `Context` / `Entity` —— 翻页游标、行概要、筛选、展开态、空态文案全在这里能被
//! `#[test]` 直接钉住；`triggers.rs` 只负责把这里的结果画出来。
//!
//! 三条不许越线：
//! 1. 顺序是引擎的（时间倒序），这里**不重排**；`since` 是引擎的 `fire_at` 游标，
//!    客户端只负责把「上一页最后一行」原样带回去；
//! 2. 四格计数（成 / 跳过 / 坏 / 跑着）是引擎 `GROUP BY` 出来的**整本账**，
//!    客户端**不重数** —— 这一页只有 20 行，数出来的数会跟「共 N 条」打架；
//! 3. 参数是引擎落库的**原文串**，原样显示（截断只在显示层，且要说出来截过）。

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone as _};
use nous_engine::triggers::{FireCounts, FireEntry, FiresPage};

/// 一页多少条（票面值）。引擎那边默认 50、上限 1000，这里按票面要 20。
pub(crate) const PAGE: u32 = 20;

/// 空态文案：面板和宽层用同一句（票面钉死）。
pub(crate) const EMPTY_TEXT: &str = "这个触发器还没被敲过，发一次 webhook / 到点 tick，账本从第一条开始记";

/// 常驻 hint：账本是引擎的，这一层只读。
pub(crate) const HINT_TEXT: &str = "账本在引擎 fires 表 · 排障只读";

/// 筛选段（全部 / 失败 / 跳过）。**只筛这一层已拉到的行**，不重新请求 ——
/// 筛选是读法，不是查询；计数那格另外来自引擎的整本账。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FireFilter {
    All,
    Failed,
    Skipped,
}

impl FireFilter {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Failed => "失败",
            Self::Skipped => "跳过",
        }
    }

    fn keeps(self, state: &str) -> bool {
        match self {
            Self::All => true,
            Self::Failed => state == "orphaned",
            Self::Skipped => state == "skipped",
        }
    }
}

/// 表里的一行（已按引擎顺序排好，附带显示用的派生字段）。
#[derive(Debug, Clone)]
pub(crate) struct Row {
    /// `fire_at`（epoch ms）：游标、去重键、展开态都用它。
    pub at: i64,
    /// 引擎原文：`done` / `skipped` / `orphaned` / `pending`。
    pub state: String,
    /// 中文状态名：成 / 跳过 / 坏 / 跑着。
    pub label: &'static str,
    /// `今天 14:32` / `昨天 09:12` / `11-16 16:20`。
    pub time: String,
    /// 谁敲的（`webhook:github`）；老引擎没有就是 `—`。
    pub who: String,
    /// 事件（`git.push`）；老引擎没有就是 `—`。
    pub event: String,
    /// 参数单行（空白压平 + 超长截断）；没有就是 `—`。
    pub arg: String,
    /// 结果列：状态名 + 引擎 note 的头一小截。
    pub res: String,
    /// 原始那一条（展开时用）。
    pub entry: FireEntry,
}

/// 流水层的全部状态。整节可以静默收起（拉失败 / 模块没开），不影响详情页别的节。
pub(crate) struct Fires {
    /// 这份账属于哪个触发器：切到别的触发器时先当没有，别拿上一条的表去显示。
    pub name: Option<String>,
    /// 引擎回包里的 `code`（可能缺省，界面拿卡片上的名字顶上）。
    pub code: String,
    /// 引擎算的整本账（四格 + 「共 N 条」都读它）。
    pub counts: FireCounts,
    pub rows: Vec<Row>,
    /// 第一页在飞。
    pub loading: bool,
    /// 「再拉更早 20 条」在飞。
    pub more: bool,
    /// 引擎回的不足一页 = 没有更早的了。
    pub exhausted: bool,
    /// 第一页失败（404 / 网络 / 模块没开）的原文。
    pub error: Option<String>,
    /// 展开的那一行（`fire_at`）。
    pub expanded: Option<i64>,
    pub filter: FireFilter,
    /// 这一层从哪个时刻算「今天 / N 分钟前」（拉到时记一笔，渲染时另给 now）。
    pub loaded_at: i64,
}

impl Fires {
    pub(crate) fn new() -> Self {
        Self {
            name: None,
            code: String::new(),
            counts: FireCounts::default(),
            rows: Vec::new(),
            loading: false,
            more: false,
            exhausted: false,
            error: None,
            expanded: None,
            filter: FireFilter::All,
            loaded_at: 0,
        }
    }

    /// 关层 / 换一条：清干净，下次打开重新拉。
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    /// 该不该现在去拉一次：同一条已经拉过（哪怕拉失败）就不再自动重试 ——
    /// 否则每一帧 `notify` 都会再发一个请求，引擎 500 的时候就是自己打自己。
    pub(crate) fn should_load(&self, name: &str) -> bool {
        !self.loading && self.name.as_deref() != Some(name)
    }

    /// 打开这一层 / 换一条触发器：清空并起第一页。
    pub(crate) fn begin(&mut self, name: &str) {
        self.reset();
        self.name = Some(name.to_string());
        self.loading = true;
    }

    /// 重新拉第一页（同一条已经看过，再次打开层）：**保留旧行**，不让表先空一下再回来。
    pub(crate) fn reload(&mut self) {
        self.loading = true;
        self.more = false;
        self.error = None;
    }

    /// 点「再拉更早 20 条」。到头了 / 已经在飞 / 第一页还没回来都不重复发。
    pub(crate) fn begin_more(&mut self) -> bool {
        if self.more || self.loading || self.exhausted || self.error.is_some() {
            return false;
        }
        self.more = true;
        true
    }

    /// 收一页。第一页（`more == false`）整表换掉，翻页（`more == true`）往后追加。
    ///
    /// `since` 是严格小于的游标，理论上两页不会重叠；仍然按 `fire_at` 去重 ——
    /// 引擎时钟回拨 / 同毫秒两条这类边角不该在表里长出重复行。
    pub(crate) fn absorb(&mut self, page: FiresPage, now_ms: i64) {
        let first = !self.more;
        self.loading = false;
        self.more = false;
        self.error = None;
        self.loaded_at = now_ms;
        if !page.code.is_empty() {
            self.code = page.code;
        }
        self.counts = page.counts;
        let short_page = (page.fires.len() as u32) < PAGE;
        if first {
            self.rows.clear();
        }
        for entry in page.fires {
            if self.rows.iter().any(|r| r.at == entry.fire_at) {
                continue;
            }
            self.rows.push(row_of(entry, now_ms));
        }
        // 短页 = 到头了。第一页就短（含 0 条）同样成立。
        self.exhausted = short_page;
    }

    /// 拉失败：第一页失败就整层说原文（不许折成空账本 —— 那等于说「没被敲过」）；
    /// 翻页失败只丢这一页，已有的行照旧看。
    pub(crate) fn failed(&mut self, message: String) {
        let first = !self.more;
        self.loading = false;
        self.more = false;
        if first {
            self.rows.clear();
            self.counts = FireCounts::default();
            self.exhausted = false;
            self.expanded = None;
            self.error = Some(message);
        } else {
            self.error = Some(message);
        }
    }

    /// 点一行：就地展开 / 收起（同一行再点收起，换一行直接换）。
    pub(crate) fn toggle(&mut self, at: i64) {
        self.expanded = if self.expanded == Some(at) { None } else { Some(at) };
    }

    /// 下一页的游标：**已拉到的最旧那一行**的 `fire_at`（不是页数、不是 offset）。
    pub(crate) fn cursor(&self) -> Option<i64> {
        self.rows.last().map(|r| r.at)
    }

    /// 筛选之后要画的行（引擎顺序原样）。
    pub(crate) fn visible(&self) -> Vec<&Row> {
        self.rows
            .iter()
            .filter(|r| self.filter.keeps(&r.state))
            .collect()
    }

    /// 展开的那一条（可能被筛选挡住 —— 那时 `None`，不再画展开块）。
    pub(crate) fn expanded_row(&self) -> Option<&Row> {
        let at = self.expanded?;
        self.visible().into_iter().find(|r| r.at == at)
    }

    /// 详情面板里那一行概要：`最近 14:32 · webhook:github · 成`。
    /// 一条账都没有就是 `None`（面板改画空态那一句）。
    pub(crate) fn latest_line(&self) -> Option<String> {
        let row = self.rows.first()?;
        let at = Local
            .timestamp_millis_opt(row.at)
            .single()
            .map(|t| t.format("%H:%M").to_string())
            .unwrap_or_else(|| row.time.clone());
        Some(format!("最近 {} · {} · {}", at, row.who, row.label))
    }

    /// 面板那行概要的右半边：`坏了 2 条`（整本账的数字，不是这一页）。
    pub(crate) fn broken_line(&self) -> String {
        if self.counts.orphaned > 0 {
            format!("坏了 {} 条", self.counts.orphaned)
        } else {
            "没有坏的".to_string()
        }
    }

    /// 清单条目上带没带 `counts`（`GET /v1/triggers` 的观测面形状）。
    ///
    /// 带就画卡片脚那一句，不带就**不画** —— 不拿别的数凑一个「大概」。
    pub(crate) fn counts_of(item: &nous_engine::triggers::TriggerItem) -> Option<FireCounts> {
        let value = item.extra.get("counts")?;
        if value.is_null() {
            return None;
        }
        serde_json::from_value(value.clone()).ok()
    }

    /// 卡片脚那一句：`流水 6 条 · 坏 1`。**只有清单回包带 `counts` 才画** ——
    /// 没有就不画（不拿别的数凑一个「大概」）。
    pub(crate) fn card_line(counts: &FireCounts) -> Option<String> {
        if counts.total() == 0 {
            return None;
        }
        Some(if counts.orphaned > 0 {
            format!("流水 {} 条 · 坏 {}", counts.total(), counts.orphaned)
        } else {
            format!("流水 {} 条", counts.total())
        })
    }

    /// 层头部左侧那句：`fires · 11-16 起`（起 = 已拉到的最旧一行）。
    pub(crate) fn range_line(&self) -> String {
        match self.rows.last() {
            Some(row) => format!("fires · {} 起", day_label(row.at)),
            None => "fires".to_string(),
        }
    }

    /// 层头部右侧那句：`失败 2 · 最近 5 分钟前`。
    pub(crate) fn head_note(&self, now_ms: i64) -> String {
        let mut out = format!("失败 {}", self.counts.orphaned);
        if let Some(row) = self.rows.first() {
            out.push_str(&format!(" · 最近 {}", ago(row.at, now_ms)));
        }
        out
    }

    /// 筛选段右边那格：`6 条 · 点一行看完整参数` / `3 条 · 已拉到的`。
    pub(crate) fn tools_note(&self) -> String {
        let shown = self.visible().len();
        if self.exhausted {
            format!("{shown} 条 · 点一行看完整参数")
        } else {
            format!("{shown} 条 · 已拉到的（共 {}）", self.counts.total())
        }
    }

    /// 底部那行：`最早到 11-16 · 共 6 条` / 还能再拉时是 `None`（画按钮）。
    pub(crate) fn footer_note(&self) -> Option<String> {
        if !self.exhausted || self.rows.is_empty() {
            return None;
        }
        let oldest = self.rows.last().map(|r| day_label(r.at)).unwrap_or_default();
        Some(format!("最早到 {oldest} · 共 {} 条", self.counts.total()))
    }
}

/// `now_ms`：渲染时算「最近 N 分钟前」用。
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn row_of(entry: FireEntry, now_ms: i64) -> Row {
    let label = state_label(&entry.state);
    let arg = entry
        .params
        .as_deref()
        .map(|p| one_line(p, 46))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "—".to_string());
    let res = match entry.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(note) => format!("{label} · {}", clip(note, 18)),
        None => label.to_string(),
    };
    Row {
        at: entry.fire_at,
        state: entry.state.clone(),
        label,
        time: time_label(entry.fire_at, now_ms),
        who: entry
            .fired_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("—")
            .to_string(),
        event: entry
            .event
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("—")
            .to_string(),
        arg,
        res,
        entry,
    }
}

/// 引擎的四种状态 → 中文。**只认这四个**：别的原样显示，不猜一个中文名。
pub(crate) fn state_label(state: &str) -> &'static str {
    match state {
        "done" => "成",
        "skipped" => "跳过",
        "orphaned" => "坏",
        "pending" => "跑着",
        _ => "?",
    }
}

/// `今天 14:32` / `昨天 09:12` / `11-16 16:20`。时间戳读不出来就是 `—`。
fn time_label(at_ms: i64, now_ms: i64) -> String {
    let Some(at) = Local.timestamp_millis_opt(at_ms).single() else {
        return "—".to_string();
    };
    let days = Local
        .timestamp_millis_opt(now_ms)
        .single()
        .map(|now| (now.date_naive() - at.date_naive()).num_days());
    match days {
        Some(0) => format!("今天 {}", at.format("%H:%M")),
        Some(1) => format!("昨天 {}", at.format("%H:%M")),
        _ => at.format("%m-%d %H:%M").to_string(),
    }
}

/// 只到日一级（层头 / 底脚那句「11-16 起」）。
fn day_label(at_ms: i64) -> String {
    Local
        .timestamp_millis_opt(at_ms)
        .single()
        .map(|t| t.format("%m-%d").to_string())
        .unwrap_or_else(|| "—".to_string())
}

/// `5 分钟前`。时钟回拨（负数）说「刚刚」，不写「-3 分钟前」。
fn ago(at_ms: i64, now_ms: i64) -> String {
    let d = (now_ms - at_ms).max(0);
    if d < 60_000 {
        "刚刚".to_string()
    } else if d < 3_600_000 {
        format!("{} 分钟前", d / 60_000)
    } else if d < 86_400_000 {
        format!("{} 小时前", d / 3_600_000)
    } else {
        format!("{} 天前", d / 86_400_000)
    }
}

/// 参数列：压成一行（空白折成一个空格），过长截断加 `…`。
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&flat, max)
}

fn clip(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max * 4));
    for (i, ch) in text.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    /// 固定「现在」：2026-12-04 14:40 本地时间（用一个能被 chrono 解出来的毫秒数）。
    fn now() -> i64 {
        Local
            .with_ymd_and_hms(2026, 12, 4, 14, 40, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn entry(at: i64, state: &str) -> serde_json::Value {
        serde_json::json!({
            "fireAt": at, "state": state,
            "firedBy": "webhook:github", "event": "git.push",
            "params": "{\"repo\": \"nous\", \"commits\": 2}", "note": null,
            "requestId": format!("trigger:repo-watch:{at}"), "paramsTruncated": false
        })
    }

    fn page(fires: Vec<serde_json::Value>) -> FiresPage {
        serde_json::from_value(serde_json::json!({
            "code": "repo-watch",
            "counts": { "done": 3, "skipped": 1, "orphaned": 1, "pending": 0 },
            "fires": fires
        }))
        .unwrap()
    }

    /// 一次拉满一页（20 行）：引擎顺序原样，状态映射成中文。
    fn full_page() -> FiresPage {
        let rows: Vec<_> = (0..20)
            .map(|i| entry(now() - (i as i64) * MIN, if i == 2 { "orphaned" } else { "done" }))
            .collect();
        page(rows)
    }

    fn loaded() -> Fires {
        let mut f = Fires::new();
        f.begin("repo-watch");
        f.absorb(full_page(), now());
        f
    }

    /// 顺序是引擎的（时间倒序），一行都不许自己排。
    #[test]
    fn rows_keep_engine_order_and_map_states() {
        let mut f = Fires::new();
        f.begin("repo-watch");
        f.absorb(
            page(vec![
                entry(now() - MIN, "done"),
                entry(now() - 2 * MIN, "skipped"),
                entry(now() - 3 * MIN, "orphaned"),
                entry(now() - 4 * MIN, "pending"),
            ]),
            now(),
        );
        assert_eq!(
            f.rows.iter().map(|r| r.at).collect::<Vec<_>>(),
            vec![now() - MIN, now() - 2 * MIN, now() - 3 * MIN, now() - 4 * MIN]
        );
        assert_eq!(
            f.rows.iter().map(|r| r.label).collect::<Vec<_>>(),
            vec!["成", "跳过", "坏", "跑着"]
        );
        assert_eq!(f.code, "repo-watch");
        // 四格是引擎算的整本账，不是这一页数出来的（这一页 4 行，账本 5 条）。
        assert_eq!(f.counts.total(), 5);
    }

    /// 老引擎（#114 之前）三列全 null：列里是 `—`，不空着、不编。
    #[test]
    fn old_engine_null_columns_render_dashes() {
        let mut f = Fires::new();
        f.begin("repo-watch");
        f.absorb(
            serde_json::from_value(serde_json::json!({
                "fires": [{
                    "fireAt": now() - MIN, "state": "done", "note": null,
                    "requestId": "trigger:repo-watch:1"
                }]
            }))
            .unwrap(),
            now(),
        );
        let row = &f.rows[0];
        assert_eq!(row.who, "—");
        assert_eq!(row.event, "—");
        assert_eq!(row.arg, "—");
        assert_eq!(row.res, "成");
        assert_eq!(f.counts.total(), 0, "没有 counts 就是全 0，不瞎补");
    }

    /// 参数列是**单行**：空白压平，过长截断加省略号（长 JSON 不许把行撑高）。
    #[test]
    fn params_column_is_one_line_and_clipped() {
        let mut f = Fires::new();
        f.begin("repo-watch");
        f.absorb(
            page(vec![serde_json::json!({
                "fireAt": now() - MIN, "state": "done",
                "firedBy": "webhook:github",
                "params": "{\n  \"repo\": \"nous\",\n  \"commits\": 2,\n  \"pusher\": \"joe\",\n  \"branch\": \"main\",\n  \"extra\": \"x\"\n}",
                "requestId": "r"
            })]),
            now(),
        );
        let arg = &f.rows[0].arg;
        assert!(!arg.contains('\n'), "参数列不许带换行：{arg}");
        assert!(arg.ends_with('…'), "超长要截断：{arg}");
        assert!(arg.starts_with('{') && arg.contains("\"repo\": \"nous\""), "{arg}");
        assert!(!arg.contains("extra"), "截到后面那段就不该出现了：{arg}");
    }

    /// 游标是**已拉到的最旧那一行**的 `fire_at`，不是页数；追加时按 `fire_at` 去重。
    #[test]
    fn cursor_is_the_oldest_row_and_pages_never_duplicate() {
        let mut f = loaded();
        let cursor = f.cursor().unwrap();
        assert_eq!(cursor, now() - 19 * MIN, "游标 = 最旧那一行");

        assert!(f.begin_more());
        assert!(f.more, "翻页在飞");
        assert!(!f.begin_more(), "飞着不重复发");

        // 引擎严格小于游标：第二页从游标再往前。故意重叠一条，表里不许长重复行。
        f.absorb(
            page(vec![
                entry(cursor, "done"),
                entry(cursor - MIN, "done"),
                entry(cursor - 2 * MIN, "orphaned"),
            ]),
            now(),
        );
        assert_eq!(f.rows.len(), 22, "20 + 2 新的，重叠那条丢掉");
        assert_eq!(f.cursor(), Some(cursor - 2 * MIN));
        assert!(!f.more);
        assert!(f.exhausted, "短页 = 到头了");
    }

    /// 不足一页 = 没有更早的了；第一页就空同样成立（空态，不是「还能拉」）。
    #[test]
    fn a_short_page_means_there_is_no_more() {
        let mut f = Fires::new();
        f.begin("repo-watch");
        f.absorb(page(vec![entry(now() - MIN, "done")]), now());
        assert!(f.exhausted);
        assert!(!f.begin_more(), "到头了不许再发");
        assert_eq!(f.footer_note().as_deref(), Some("最早到 12-04 · 共 5 条"));

        let mut empty = Fires::new();
        empty.begin("repo-watch");
        empty.absorb(page(vec![]), now());
        assert!(empty.exhausted);
        assert!(empty.rows.is_empty());
        assert_eq!(empty.footer_note(), None, "空账本不画「最早到」");
        assert_eq!(empty.latest_line(), None, "空账本没有「最近」");
    }

    /// 展开态：同一行再点收起，换一行直接换；翻页追加之后展开态不丢。
    #[test]
    fn expand_toggles_and_survives_paging() {
        let mut f = loaded();
        let at = f.rows[2].at;
        f.toggle(at);
        assert_eq!(f.expanded_row().map(|r| r.at), Some(at));
        f.toggle(at);
        assert!(f.expanded_row().is_none());

        f.toggle(at);
        f.begin_more();
        f.absorb(page(vec![entry(now() - 40 * MIN, "done")]), now());
        assert_eq!(f.expanded_row().map(|r| r.at), Some(at), "翻页不动展开态");
    }

    /// 筛选只筛已拉到的行；计数那格读引擎的整本账（不跟着筛子缩水）。
    #[test]
    fn filters_narrow_the_rows_but_counts_stay_engine_wide() {
        let mut f = loaded();
        assert_eq!(f.visible().len(), 20);
        f.filter = FireFilter::Failed;
        assert_eq!(f.visible().len(), 1, "这一页只有第 3 行是 orphaned");
        assert_eq!(f.counts.orphaned, 1, "整本账的数字");
        f.filter = FireFilter::Skipped;
        assert!(f.visible().is_empty(), "这一页没有 skipped");
        assert_eq!(f.counts.skipped, 1, "账本里有，只是不在这一页");

        // 被筛掉的行展开着：不画展开块（不然看不见行、却看见它的详情）。
        f.filter = FireFilter::Failed;
        f.toggle(f.rows[2].at);
        assert!(f.expanded_row().is_some());
        f.filter = FireFilter::Skipped;
        assert!(f.expanded_row().is_none());
    }

    /// 时间列：今天 / 昨天 / 再往前给日期。
    #[test]
    fn time_column_says_today_yesterday_then_the_date() {
        assert_eq!(time_label(now() - 8 * MIN, now()), "今天 14:32");
        assert_eq!(time_label(now() - 24 * 60 * MIN, now()), "昨天 14:40");
        let old = time_label(now() - 30 * 24 * 60 * MIN, now());
        assert_eq!(old.len(), 11, "MM-DD HH:MM 十一格：{old}");
        assert_eq!(&old[2..3], "-", "{old}");
        assert_eq!(&old[5..6], " ", "{old}");
        assert_eq!(time_label(now() - 30 * 24 * 60 * MIN, now()), old, "同一时刻同一写法");
        assert_eq!(time_label(i64::MIN, now()), "—", "读不出来的时间戳给破折号");
    }

    /// 「最近 N 分钟前」：负数（时钟回拨）说刚刚。
    #[test]
    fn relative_time_never_goes_negative() {
        assert_eq!(ago(now() - 30_000, now()), "刚刚");
        assert_eq!(ago(now() + 5 * MIN, now()), "刚刚", "时钟回拨不许写 -5 分钟前");
        assert_eq!(ago(now() - 5 * MIN, now()), "5 分钟前");
        assert_eq!(ago(now() - 3 * 60 * MIN, now()), "3 小时前");
        assert_eq!(ago(now() - 3 * 24 * 60 * MIN, now()), "3 天前");
    }

    /// 面板一行概要 + 「坏了 N 条」；层头 / 底脚那句也来自同一份数。
    #[test]
    fn panel_and_layer_lines_come_from_the_same_page() {
        let f = loaded();
        assert_eq!(f.latest_line().as_deref(), Some("最近 14:40 · webhook:github · 成"));
        assert_eq!(f.broken_line(), "坏了 1 条");
        assert_eq!(f.range_line(), "fires · 12-04 起");
        assert_eq!(f.head_note(now()), "失败 1 · 最近 刚刚");
        assert_eq!(f.tools_note(), "20 条 · 已拉到的（共 5）");

        let mut clean = Fires::new();
        clean.begin("repo-watch");
        clean.absorb(
            serde_json::from_value(serde_json::json!({
                "counts": { "done": 2 }, "fires": [entry(now() - MIN, "done")]
            }))
            .unwrap(),
            now(),
        );
        assert_eq!(clean.broken_line(), "没有坏的");
    }

    /// 清单条目上的 `counts`：带了才画卡片脚；老引擎（没有这键）就是 `None`。
    #[test]
    fn counts_on_a_list_item_are_optional() {
        let item: nous_engine::triggers::TriggerItem = serde_json::from_value(serde_json::json!({
            "name": "repo-watch", "version": "12", "summary": "",
            "counts": { "done": 4, "skipped": 1, "orphaned": 1, "pending": 0 }
        }))
        .unwrap();
        let counts = Fires::counts_of(&item).expect("清单带 counts");
        assert_eq!(counts.total(), 6);

        let old: nous_engine::triggers::TriggerItem = serde_json::from_value(serde_json::json!({
            "name": "repo-watch", "version": "12", "summary": ""
        }))
        .unwrap();
        assert!(Fires::counts_of(&old).is_none(), "没有 counts 就不画");
    }

    /// 卡片脚那一句只在清单回包带 `counts` 时才有；一条账都没有就不画。
    #[test]
    fn card_line_needs_counts_and_a_non_empty_ledger() {
        let counts: FireCounts = serde_json::from_value(serde_json::json!({
            "done": 4, "skipped": 1, "orphaned": 1, "pending": 0
        }))
        .unwrap();
        assert_eq!(Fires::card_line(&counts).as_deref(), Some("流水 6 条 · 坏 1"));
        let clean: FireCounts = serde_json::from_value(serde_json::json!({ "done": 4 })).unwrap();
        assert_eq!(Fires::card_line(&clean).as_deref(), Some("流水 4 条"));
        assert_eq!(Fires::card_line(&FireCounts::default()), None, "零条不画");
    }

    /// 第一页失败：说原文，**不许**折成空账本（那等于说「没被敲过」）；
    /// 翻页失败：已拉到的行留着，只把这句话贴出来。
    #[test]
    fn failure_keeps_the_reason_and_never_fakes_an_empty_ledger() {
        let mut f = Fires::new();
        f.begin("gone-watch");
        f.failed("引擎 404：trigger gone-watch not found".into());
        assert!(!f.loading);
        assert!(f.rows.is_empty());
        assert_eq!(
            f.error.as_deref(),
            Some("引擎 404：trigger gone-watch not found"),
            "原文透传"
        );
        assert!(!f.exhausted, "拉失败不是「到头了」");

        let mut f = loaded();
        assert!(f.begin_more());
        f.failed("任务挂了：connection reset".into());
        assert_eq!(f.rows.len(), 20, "翻页失败不许把已有的行清掉");
        assert_eq!(f.error.as_deref(), Some("任务挂了：connection reset"));
        assert!(!f.more);
    }

    /// 惰性拉一次：同一条拉失败后不再自动重试（否则每帧一个请求），换一条才拉。
    #[test]
    fn should_load_is_lazy_and_does_not_retry_a_failed_name() {
        let mut f = Fires::new();
        assert!(f.should_load("a"));
        f.begin("a");
        assert!(!f.should_load("a"), "飞着的时候不重复发");
        f.failed("404".into());
        assert!(!f.should_load("a"), "拉失败记住这条，不重试成风暴");
        assert!(f.should_load("b"), "换一条才拉");
        f.begin("b");
        assert!(f.rows.is_empty() && f.error.is_none(), "换一条：上一条的账和错都不许留着");
    }

    /// 同一条再次打开：旧行留着、旧错清掉，拉回来再整表换 —— 不让表先空一下。
    #[test]
    fn reloading_the_same_name_keeps_the_old_rows() {
        let mut f = loaded();
        assert!(!f.should_load("repo-watch"), "同一条已经拉过");
        f.reload();
        assert!(f.loading);
        assert_eq!(f.rows.len(), 20, "重拉时旧行不许先清空（那会闪一下）");
        assert!(f.error.is_none());
    }

    /// 引擎落库时截过参数尾巴：显示层要说出来（`false` 不等于没参数）。
    #[test]
    fn truncated_params_say_so() {
        let mut f = Fires::new();
        f.begin("repo-watch");
        f.absorb(
            page(vec![serde_json::json!({
                "fireAt": now() - MIN, "state": "done", "firedBy": "webhook:github",
                "params": "{\"a\": 1", "paramsTruncated": true, "requestId": "r"
            })]),
            now(),
        );
        assert!(f.rows[0].entry.params_truncated);
        assert_eq!(f.rows[0].arg, "{\"a\": 1");
    }

    /// 状态词表只认引擎那四个；别的原样不猜（`?` 比编一个中文名诚实）。
    #[test]
    fn unknown_states_are_not_translated() {
        assert_eq!(state_label("done"), "成");
        assert_eq!(state_label("skipped"), "跳过");
        assert_eq!(state_label("orphaned"), "坏");
        assert_eq!(state_label("pending"), "跑着");
        assert_eq!(state_label("exploded"), "?");
    }
}
