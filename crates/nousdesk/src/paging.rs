//! Desk#100：`GET /v1/sessions/:id/entries` 的**分页**（自动拉旧页 + 滚动锚）。
//!
//! 协议那一半只动 `crates/nous-engine`：`entries_page(id, limit, cursor)`。
//! 引擎给的 `next` 是**不透明游标**（`d<base36>`），客户端只做一件事 —— 原样回传，
//! 不解码、不改写、不自己编页码（`wire.md`「GET /v1/sessions/:id/entries」）。
//!
//! 这一层是纯的，不碰 HTTP、不碰 GPUI：
//!
//! | 这里 | 消费方 |
//! | --- | --- |
//! | [`Paging`] | `app.rs` 的「还有没有更早的一页」「现在能不能拉」 |
//! | [`at_top`] | 主视图滚动回调：到顶附近才拉旧页 |
//! | [`Anchor`] / [`restore_offset`] | 前插之后把视口钉回原来那一条 |
//!
//! **判据（#100）**：prepend 之后不重复、不漏、顺序不乱；主视图不被打到最底下；
//! 目录的 `entry_index` 跟着 entries 走（它本来就是下标，entries 对了它就对）。

use std::collections::HashSet;

use nous_engine::types::Entry;
use serde_json::Value;

use crate::history;

/// 一次拉多少条。
///
/// 引擎的**默认页就是上限 1000**（`ENTRIES_MAX_LIMIT`，见 `wire.md`），一屏只要几十条 ——
/// 首屏拉 1000 条等于「一次性把整库塞进来」，而主视图只画最近 12 条。这里显式要 100：
/// 首屏快，往回翻的时候一页一页补（1000 条的会话 = 10 页，正好是 #100 的验收场景）。
pub const PAGE: usize = 100;

/// 离顶多少像素算「到顶附近」。一行气泡大概 60–200px，给一屏的 1/6 左右：
/// 手感上「还在往上滚」就先别等用户真撞到底。
pub const TOP_PX: f32 = 160.;

/// 视口是不是在顶上（`offset.y` 往下滚是负值，顶上是 0）。
pub fn at_top(offset_y: f32) -> bool {
    offset_y >= -TOP_PX
}

/// 引擎的 `next` 是不透明串：**只有非空字符串才算**游标。
///
/// `null` / 空串 / 别的形状（对象、数字…）一律当「没有下一页」：客户端不认识的
/// 东西**不猜、不序列化、不回传** —— `wire.md` 的规矩是游标原样回传，所以
/// 客户端自己 `to_string()` 一个形状就是自造契约。
pub fn cursor_text(next: &Option<Value>) -> Option<String> {
    match next.as_ref() {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// 一页 pull 完之后引擎的交代（日志 / 状态用，UI 不用它做业务判断；
/// 「还有没有下一页」一律看 [`Paging::has_more`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageOutcome {
    /// 这一页并进去了 `n` 条新 entry。
    Added(usize),
    /// 引擎又给了同一段（重叠页），一条都不新 —— 不再问同一个游标。
    Empty,
    /// 引擎没往前走（同一个游标回来了）：收工，不再问第二遍。
    Exhausted,
}

/// 分页状态机：**只有游标、没有一个页码**。
///
/// 三条硬规矩：
/// 1. 正在拉的时候不许再拉（一个滚动事件一页，别几十个请求打上去）；
/// 2. 同一个游标只问一次（引擎哪天不推进游标，这里也不会死循环）；
/// 3. 失败**不清游标**（网络抖一下不该让「更早」永远拉不回来）。
#[derive(Debug, Default)]
pub struct Paging {
    /// 引擎给的下一页游标（原样）。
    next: Option<String>,
    /// 正在飞的那一页问的游标（成功之后才记进 `asked`）。
    inflight: Option<String>,
    /// 有没有一页在飞。
    loading: bool,
    /// 引擎说没有了（或者游标不推进）。
    exhausted: bool,
    /// 已经拉过的页数（首屏算第 1 页）。
    pages: usize,
    /// 已经**真正问过**的游标。重复 = 引擎没推进 → 收工。
    asked: HashSet<String>,
}

impl Paging {
    /// 首屏（整份替换）回来了：记下 `next`，页数归 1。
    pub fn reset(&mut self, next: &Option<Value>) {
        self.next = cursor_text(next);
        self.inflight = None;
        self.loading = false;
        self.exhausted = self.next.is_none();
        self.pages = 1;
        self.asked.clear();
    }

    /// 换会话 / 清空：一个字节都不留。
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// 还有更早的页吗（且现在就能拉）。
    pub fn has_more(&self) -> bool {
        !self.exhausted && self.next.is_some() && !self.loading
    }

    pub fn pages(&self) -> usize {
        self.pages
    }

    /// 开始拉下一页：返回要原样回传的游标。
    ///
    /// `None` = 现在不该拉（在飞 / 没有了 / 这条游标刚问过）。
    pub fn begin(&mut self) -> Option<String> {
        if self.loading || self.exhausted {
            return None;
        }
        let cursor = self.next.clone()?;
        if self.asked.contains(&cursor) {
            self.exhausted = true;
            return None;
        }
        self.loading = true;
        self.inflight = Some(cursor.clone());
        Some(cursor)
    }

    /// 一页回来了：`next` 是这一页给的下一页游标，`added` 是**新并进来的条数**。
    pub fn finish(&mut self, next: &Option<Value>, added: usize) -> PageOutcome {
        self.loading = false;
        self.pages += 1;
        // 这一页真的问出去了：记一笔，下次再要同一条就是引擎没往前走。
        if let Some(cursor) = self.inflight.take() {
            self.asked.insert(cursor);
        }
        match cursor_text(next) {
            Some(cursor) if self.asked.contains(&cursor) => {
                self.exhausted = true;
                self.next = None;
                PageOutcome::Exhausted
            }
            Some(cursor) => {
                self.next = Some(cursor);
                if added == 0 {
                    PageOutcome::Empty
                } else {
                    PageOutcome::Added(added)
                }
            }
            None => {
                self.exhausted = true;
                self.next = None;
                PageOutcome::Added(added)
            }
        }
    }

    /// 这一页没拉成：`loading` 落回去，游标留着 —— 下一次滚到顶还会再试。
    pub fn fail(&mut self) {
        self.loading = false;
        // 这条游标没真问成（网络断了 / 会话切走了），不算「问过」，下次照问。
        self.inflight = None;
    }
}

/// 滚动锚：prepend 之前视口顶上那一条 entry。
///
/// **按 durable id 记，不按下标** —— 前插 100 条之后同一个下标已经是另一条消息了。
#[derive(Debug, Clone, PartialEq)]
pub struct Anchor {
    /// `history::key` 的形状（`entry.id` 的字面量）。
    pub entry: String,
    /// 抓到锚时它在滚动容器里的孩子下标（`ScrollHandle::top_item`）。
    pub child: usize,
    /// 这一行里被滚掉的那段像素（`logical_scroll_top` 的第二个值，负数 / 0）。
    pub px: f32,
}

/// `entry.id` → 它在 `entries` 里的下标。
pub fn index_of(entries: &[Entry], id: &str) -> Option<usize> {
    entries
        .iter()
        .position(|entry| history::key(entry).as_deref() == Some(id))
}

/// 锚定那行在**新布局**里落到视口顶之后，再补回这一行里被滚掉的那段像素。
///
/// 参数都是窗口坐标（gpui 的 `bounds.top()` / `bounds_for_item(ix).top()`）：
/// `scroll_to_top_of_item` 会把偏移设成 `viewport_top - child_top`，
/// 想让它跟原来一模一样，还得加上 `residual`（负值 = 这一行往上滚了一点）。
pub fn restore_offset(viewport_top: f32, child_top: f32, residual: f32) -> f32 {
    viewport_top - child_top + residual
}

/// 历史前插 `added` 条之后，**主视图窗口的起点**（`nav.main_from`）。
///
/// #100 修订：往上读 = **窗口向上扩**，不是把窗口跟着前插往后挪 —— 后者会让
/// 新拉到的旧页永远待在窗口上面、用户根本滚不到（实现证明过，见 `decisions.md`）。
/// 所以前插之后窗口一律从 0 起（已加载的历史整段摆开），顶栏「收起」
/// （`SessionNav::is_short` / `nav_ui::collapse_button`）负责还原成最近 `KEEP` 条。
/// `added == 0`（重叠页 / 一条都不新）→ 窗口不动。
pub fn main_from_after_prepend(current: Option<usize>, added: usize) -> Option<usize> {
    if added == 0 {
        return current;
    }
    Some(0)
}

/// 前插之后要不要把视口钉回去：锚定那行在**新布局**里的孩子下标。
///
/// `None`（锚被挤出窗口 / 找不到）或跟旧值一样（这一行在滚动容器里没动过）
/// → 不碰用户的偏移，动了就是抢。#100 的实现 bug 正是这里：窗口跟着前插往后挪时
/// 孩子下标永远不变，`arm_anchor` 每次都提前 return、滚动锚成了死代码。
pub fn rearmed_child(old_child: usize, new_child: Option<usize>) -> Option<usize> {
    new_child.filter(|child| *child != old_child)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(id: i64, kind: &str, text: &str) -> Entry {
        Entry {
            id: json!(id),
            kind: kind.into(),
            text: if text.is_empty() {
                None
            } else {
                Some(text.into())
            },
            parent: None,
            extra: Default::default(),
        }
    }

    // ── 状态机 ──────────────────────────────────────────────

    #[test]
    fn 首屏没有下一页就不用拉() {
        let mut paging = Paging::default();
        paging.reset(&None);
        assert!(!paging.has_more());
        assert_eq!(paging.begin(), None);
        assert_eq!(paging.pages(), 1, "首屏算第 1 页");
    }

    #[test]
    fn 游标原样回传_拉到没有就收工() {
        let mut paging = Paging::default();
        paging.reset(&Some(json!("d3f")));
        assert!(paging.has_more());
        assert_eq!(paging.begin().as_deref(), Some("d3f"), "原样，不解码");
        assert!(!paging.has_more(), "在飞的时候不许再拉");
        assert_eq!(paging.begin(), None);
        assert_eq!(paging.finish(&Some(json!("d1")), 3), PageOutcome::Added(3));
        assert_eq!(paging.begin().as_deref(), Some("d1"));
        assert_eq!(paging.finish(&None, 2), PageOutcome::Added(2));
        assert!(!paging.has_more());
        assert_eq!(paging.pages(), 3, "首屏 + 两页");
    }

    #[test]
    fn 引擎不推进游标也不死循环() {
        let mut paging = Paging::default();
        paging.reset(&Some(json!("d9")));
        assert_eq!(paging.begin().as_deref(), Some("d9"));
        // 同一个游标又回来了：不再问第二遍，直接收工。
        assert_eq!(
            paging.finish(&Some(json!("d9")), 0),
            PageOutcome::Exhausted
        );
        assert!(!paging.has_more());
        assert_eq!(paging.begin(), None);
    }

    #[test]
    fn 重叠页一条不新_也照样往前走() {
        let mut paging = Paging::default();
        paging.reset(&Some(json!("d5")));
        let _ = paging.begin();
        assert_eq!(paging.finish(&Some(json!("d2")), 0), PageOutcome::Empty);
        assert!(paging.has_more(), "空页不等于没有下一页");
        assert_eq!(paging.begin().as_deref(), Some("d2"));
    }

    #[test]
    fn 拉失败了游标还留着_下一次还能试() {
        let mut paging = Paging::default();
        paging.reset(&Some(json!("d7")));
        let _ = paging.begin();
        paging.fail();
        // 还在飞的时候 `has_more()` 是 false；这条过了就说明 loading 落回去了。
        assert!(paging.has_more(), "网络抖一下不该把更早的永远弄丢");
        assert_eq!(paging.begin().as_deref(), Some("d7"));
    }

    #[test]
    fn 换会话清干净() {
        let mut paging = Paging::default();
        paging.reset(&Some(json!("d1")));
        let _ = paging.begin();
        paging.finish(&Some(json!("d0")), 4);
        paging.clear();
        assert!(!paging.has_more());
        assert_eq!(paging.pages(), 0);
        assert_eq!(paging.begin(), None);
    }

    #[test]
    fn 游标不是字符串也不猜() {
        // 今天的引擎给字符串（`d<base36>`）；别的形状 = 不认识 = 当没有下一页。
        // 客户端**不** `to_string()` 自造游标（`wire.md`：游标是不透明串，原样回传）。
        assert_eq!(cursor_text(&Some(json!({"after": 7}))), None, "对象也不猜");
        assert_eq!(cursor_text(&Some(json!(7))), None, "数字也不猜");
        assert_eq!(cursor_text(&Some(json!(null))), None);
        assert_eq!(cursor_text(&Some(json!(""))), None, "空串 = 没有了");
        assert_eq!(cursor_text(&Some(json!("d3f"))).as_deref(), Some("d3f"));
        assert_eq!(cursor_text(&None), None);

        // 状态机跟着走：形状不认识 = 没有下一页，不去问一个编出来的游标。
        let mut paging = Paging::default();
        paging.reset(&Some(json!({"after": 7})));
        assert!(!paging.has_more());
        assert_eq!(paging.begin(), None);
    }

    // ── 触发条件 / 滚动锚 ───────────────────────────────────

    #[test]
    fn 到顶附近才拉旧页() {
        assert!(at_top(0.), "在顶上");
        assert!(at_top(-120.), "一屏之内往上滚");
        assert!(!at_top(-400.), "翻旧账翻到半山腰，别偷偷加请求");
    }

    /// 锚换算：prepend 之后「锚定那行放到视口顶」+ 补回被滚掉的那几像素
    /// = 眼睛看到的画面一个像素都不动。
    #[test]
    fn 滚动锚偏移换算() {
        // 视口顶在 y=100；新布局里锚定那行的顶在 y=1800（上面多了 1700px 的旧内容）。
        let offset = restore_offset(100., 1800., 0.);
        assert_eq!(offset, -1700.);
        // 抓到锚时这一行已经被滚掉 24px：偏移再往回补 24px。
        let offset = restore_offset(100., 1800., -24.);
        assert_eq!(offset, -1724.);
        // 前插 0 行、锚还在原位：偏移就是原来的偏移（不抖）。
        assert_eq!(restore_offset(100., 100., 0.), 0.);
    }

    #[test]
    fn 前插后主视图窗口从_0_起() {
        assert_eq!(main_from_after_prepend(Some(988), 100), Some(0), "旧页要真的进视窗");
        assert_eq!(main_from_after_prepend(None, 100), Some(0));
        assert_eq!(main_from_after_prepend(Some(0), 100), Some(0), "已经在最上面");
        assert_eq!(
            main_from_after_prepend(Some(988), 0),
            Some(988),
            "重叠页一条不新 → 窗口不动"
        );
        assert_eq!(main_from_after_prepend(None, 0), None);
    }

    /// `from_of` 才是主视图真正的起点：前插 100 条之后必须覆盖到第 0 条，
    /// 而顶栏「收起」仍能还原成最近 `KEEP` 条。
    #[test]
    fn 前插后窗口把已加载的历史整段摆开() {
        let mut nav = crate::nav_ui::SessionNav::new();
        assert_eq!(nav.from_of(1200), crate::session_nav::main_from(1200));
        nav.main_from = main_from_after_prepend(nav.main_from, 100);
        assert_eq!(nav.from_of(1300), 0, "整段已加载的历史都摆开（能往上读）");
        nav.main_from = None; // 顶栏「收起」
        assert!(nav.is_short(1300));
        assert_eq!(nav.from_of(1300), crate::session_nav::main_from(1300));
    }

    #[test]
    fn 锚行孩子下标变了才要钉回去() {
        assert_eq!(rearmed_child(4, Some(190)), Some(190), "往后挪 = 要钉");
        assert_eq!(rearmed_child(7, Some(7)), None, "没动过就别抢用户的偏移");
        assert_eq!(rearmed_child(7, None), None, "锚被挤出窗口 → 什么都不做");
    }

    #[test]
    fn 按_id_找回下标() {
        let entries = vec![e(4, "pi.user", "旧"), e(9, "pi.assistant", "新")];
        assert_eq!(index_of(&entries, "9"), Some(1));
        assert_eq!(index_of(&entries, "4"), Some(0));
        assert_eq!(index_of(&entries, "nope"), None);
    }

    // ── 一千条：逐页拉全（假引擎 + 真 merge + 真目录）──────────

    /// 假引擎：`all` 是**旧的在前**的全量；按引擎口径倒序分发，`limit` 条一页，
    /// 游标是不透明串（这里用 `d<offset>` 模拟，客户端不许解它）。
    fn serve(all: &[Entry], limit: usize, cursor: Option<&str>) -> (Vec<Entry>, Option<Value>) {
        let desc: Vec<&Entry> = all.iter().rev().collect();
        let start = cursor
            .map(|c| c.trim_start_matches('d').parse::<usize>().expect("游标是引擎给的"))
            .unwrap_or(0);
        let items: Vec<Entry> = desc
            .iter()
            .skip(start)
            .take(limit)
            .map(|entry| (*entry).clone())
            .collect();
        let next = (start + items.len() < desc.len())
            .then(|| json!(format!("d{}", start + items.len())));
        (items, next)
    }

    /// 1000 条的会话：一页 `PAGE` 条，逐页往回翻到 `next == null`。
    ///
    /// 钉的是 #100 的验收数字：**逐页拉全后目录的 `entry_index` 一个都不错**。
    /// 目录里的 `entry_index` 就是 `entries` 的下标，所以「不错位」= 前插之后
    /// `entries` 还是引擎那个升序、不重不漏。
    #[test]
    fn 一千条逐页拉全_目录下标不错位() {
        // 495 轮 × 2（问 + 答）= 990，每 50 轮一条 compaction = 10，**正好 1000 条**。
        let mut all: Vec<Entry> = Vec::new();
        let mut id = 0i64;
        for round in 0..495 {
            id += 1;
            all.push(e(id, "pi.user", &format!("第 {round} 问")));
            id += 1;
            all.push(e(id, "pi.assistant", &format!("第 {round} 答")));
            if round % 50 == 0 {
                id += 1;
                all.push(e(id, "pi.compaction", "<summary>压缩</summary>"));
            }
        }
        let total = all.len();
        assert_eq!(total, 1000, "票面验的是 1000 条（990 聊天 + 10 边界），别少造");

        let mut entries: Vec<Entry> = Vec::new();
        let mut paging = Paging::default();
        let (first, next) = serve(&all, PAGE, None);
        // 引擎新的在前，聊天区旧的在上：先翻正，再并（首屏是整份替换）。
        let first_asc: Vec<Entry> = first.into_iter().rev().collect();
        assert_eq!(history::merge(&mut entries, &first_asc).added, PAGE);
        paging.reset(&next);

        let mut guard = 0;
        while let Some(cursor) = paging.begin() {
            guard += 1;
            assert!(guard < 100, "翻页没收敛");
            let (items, next) = serve(&all, PAGE, Some(&cursor));
            let older: Vec<Entry> = items.into_iter().rev().collect();
            let report = history::merge(&mut entries, &older);
            paging.finish(&next, report.added);
        }

        // 1) 一条不多、一条不少、一条不重。
        assert_eq!(entries.len(), total);
        let ids: Vec<i64> = entries.iter().filter_map(|e| e.id.as_i64()).collect();
        assert_eq!(ids, (1..=total as i64).collect::<Vec<_>>(), "升序 + 不重不漏");
        assert_eq!(paging.pages(), 10, "1000 条 / 一页 {PAGE} 条 = 正好 10 页");

        // 2) 目录：每一轮的 `entry_index` 必须正好落在它那条 user entry 上。
        //    期望值是独立扫出来的（谁 `pi.user` 谁开一轮），不是拿代码反推。
        let mut expected: Vec<usize> = Vec::new();
        let mut boundaries = 0usize;
        for (i, entry) in entries.iter().enumerate() {
            if entry.kind == "pi.compaction" {
                boundaries += 1;
            }
            if entry.kind == "pi.user" && entry.text.as_deref() != Some("") {
                expected.push(i);
            }
        }
        let groups = crate::session_nav::build_nav(
            &entries,
            &std::collections::HashMap::new(),
            None,
            false,
            None,
        );
        let rounds: Vec<&crate::session_nav::NavRound> =
            groups.iter().flat_map(|g| g.rounds.iter()).collect();
        let user_rounds: Vec<usize> = rounds
            .iter()
            .filter(|r| !r.synthetic)
            .map(|r| r.entry_index)
            .collect();
        assert_eq!(
            user_rounds, expected,
            "每一轮的起点都是那条 user entry（前插 100 条之后照样对）"
        );
        assert!(boundaries > 0, "场景里得有 compaction 边界");

        // 3) 每轮的起点在 entries 里真的是一条可见的 user entry。
        for r in rounds.iter().filter(|r| !r.synthetic) {
            assert!(crate::history::chat_visible(&entries[r.entry_index]));
            assert!(crate::history::classify(&entries[r.entry_index].kind).is_chat());
        }
    }

    /// 相邻两页**重叠一条**（引擎的游标边界允许重叠）：按 durable id 去重，
    /// 历史里不许多出一条 —— 主视图宁可少拉一条，也不许同一句话出现两遍。
    #[test]
    fn 相邻两页重叠一条不重复() {
        let mut entries: Vec<Entry> = Vec::new();
        // 首屏（新的在前）→ 翻正 → 并：4、5。
        let first: Vec<Entry> = vec![e(5, "pi.assistant", "答二"), e(4, "pi.user", "问二")]
            .into_iter()
            .rev()
            .collect();
        assert_eq!(history::merge(&mut entries, &first).added, 2);
        // 第二页把 4 又给了一遍（重叠 1 条）+ 更早的 2、3。
        let second: Vec<Entry> = vec![
            e(4, "pi.user", "问二"),
            e(3, "pi.assistant", "答一"),
            e(2, "pi.user", "问一"),
        ]
        .into_iter()
        .rev()
        .collect();
        let report = history::merge(&mut entries, &second);
        assert_eq!(report.added, 2, "重叠的那条不算新的");
        assert_eq!(report.replaced, 1, "同 id 就地换内容，不长第二条");
        let ids: Vec<i64> = entries.iter().filter_map(|e| e.id.as_i64()).collect();
        assert_eq!(ids, vec![2, 3, 4, 5]);
    }

    /// 未读只看引擎水位 + entry 时间：前插 100 条旧账之后，原来那几轮的
    /// 「读过没有」不许变（`/v1/unread` 的水位不给客户端改）。
    #[test]
    fn 前插旧账不改未读语义() {
        let now = 1_760_000_000_000i64;
        let mut entries: Vec<Entry> = vec![
            e(1, "pi.user", "问一"),
            e(2, "pi.assistant", "答一"),
            e(3, "pi.user", "问二"),
            e(4, "pi.assistant", "答二"),
        ];
        let times = std::collections::HashMap::from([
            ("1".to_string(), now - 60_000),
            ("3".to_string(), now + 60_000),
        ]);
        let before: Vec<(usize, bool)> =
            crate::session_nav::build_nav(&entries, &times, Some(now), true, None)
                .iter()
                .flat_map(|g| g.rounds.iter())
                .map(|r| (r.entry_index, r.after_read))
                .collect();
        assert_eq!(before, vec![(0, false), (2, true)]);

        // 只有旧账（更早的时间、更小的 id）前插进来，水位不动。
        // 旧账用**更小的 id**（引擎的 `EntryId` 单调），别撞上已经在历史里的那几条。
        history::merge(
            &mut entries,
            &[e(-2, "pi.user", "很久以前"), e(-1, "pi.assistant", "")],
        );
        let after: Vec<(usize, bool)> =
            crate::session_nav::build_nav(&entries, &times, Some(now), true, None)
                .iter()
                .flat_map(|g| g.rounds.iter())
                .map(|r| (r.entry_index, r.after_read))
                .collect();
        // 旧账自己排在「更早」，未读标记跟着它自己的时间走 —— 原来两轮的标记没变。
        assert_eq!(after, vec![(0, false), (2, false), (4, true)]);
    }

    /// 1000 条拉全之后，**待审批的那一轮不被 KEEP=12 截掉**：主视图下限跟着
    /// 活跃轮次（`active_floor`）走，不跟着「最近 12 条」走。
    #[test]
    fn 待审批那一轮不被_keep_截掉() {
        let mut all: Vec<Entry> = Vec::new();
        let mut id = 0i64;
        // 330 轮闲聊。
        for round in 0..330 {
            id += 1;
            all.push(e(id, "pi.user", &format!("第 {round} 问")));
            id += 1;
            all.push(e(id, "pi.assistant", &format!("第 {round} 答")));
        }
        // 最后一轮：用户问一句，然后一串工具输出（审批卡就挂在这轮里），
        // 一路把「最近 12 条」挤到后面去。
        id += 1;
        let last_user = id;
        all.push(e(id, "pi.user", "改 production 分支"));
        for n in 0..30 {
            id += 1;
            all.push(e(id, "pi.tool-result", &format!("工具输出 {n}")));
        }
        let total = all.len();
        let floor = crate::session_nav::active_floor(&all).expect("有用户消息");
        assert_eq!(all[floor].id, json!(last_user), "活跃轮次从最后那条用户消息起");
        let from = crate::session_nav::main_from_floor(total, Some(floor));
        assert!(
            from <= floor,
            "主视图下限 {from} 必须越过活跃轮次 {floor}（KEEP=12 只裁旧轮）"
        );
        assert!(
            all[from..].iter().any(|e| e.id == json!(last_user)),
            "待审批那一轮的起点要在视窗里"
        );
        assert!(
            total - from > crate::session_nav::KEEP,
            "活跃轮次的那些工具输出整段可见，不是只剩 12 条"
        );
    }
}
