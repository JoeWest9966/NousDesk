//! 扩展的「发布历史 + 一键回滚」页（Desk#67，照 `demo/ext-history/preview.html` 的定稿）。
//!
//! 为什么单开一个文件：`resources.rs` 已经 ≈3000 行，扩展的发布历史是**一整块**
//! 独立的界面（详情段 + 整页 + 回滚确认 + 回滚后横幅），跟列表 / 类别树没有耦合。
//! `resources.rs` 只留三处最小接线：状态字段、详情末尾挂段、浏览态让位给整页。
//!
//! ## 形状（用户 2026-12-05 挑的，不再变）
//!
//! - **入口 A**：详情正文末尾常驻「发布历史 · N 版 ›」+ 最近 3 行；点段头进整页。
//! - **回滚按钮 B**：只在历史**列表行**上（详情头不放快捷按钮）—— 一处一个入口，
//!   「一键」= 列表里一击 + 确认层。
//! - 整页：全宽列表 + 底部条（选中版 + 「回到这版」）；`Esc` / 「← 回详情」返回。
//! - 确认层 460 宽：三行影响（落点 / 引擎 / 连带）；盘上有草稿时红框点名
//!   `M <ext>/index.js` 这类路径、按钮从绿「回到这版」变红「仍然回滚」。
//! - 回滚后**停在工作区**（不 commit、不 push）：蓝横幅
//!   「已回到 vX（未发布）—— 引擎跑的还是 vY」+ 发布 / 撤销。
//!
//! ## 不做什么
//!
//! - 客户端不往历史里插「回滚」那条：下一次 `history` 拉到才算（decisions 2026-12-05）。
//! - 不做自动 stash：草稿态只**说清楚**会丢哪些文件。
//! - 不做单文件回滚（那是 diff 浏览器）。

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use nous_engine::{HistoryItem, RepoPending};

use crate::app::Desktop;

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

fn muted() -> u32 {
    t().p.muted
}
fn text_color() -> u32 {
    t().p.text
}
fn line_color() -> u32 {
    t().p.line
}

/// 详情段拉多少条：够画最近 3 行，还能让「全部 N 版」在常见规模下是真的。
pub(crate) const DETAIL_LIMIT: usize = 50;

/// 整页拉多少条。回包正好这么多条 = 后面可能还有，段头改口「最近 N 版（更多未列）」
/// —— 客户端不翻页，也不假装拉全了（评审 C1）。
pub(crate) const PAGE_LIMIT: usize = 500;

/// 回滚后的那层蓝：**不是** amber。amber 是「有改动没发布」的常规态，
/// 蓝是「刚做了一次回滚」—— 两件事用两个颜色，不然横幅一出来分不清是哪种。
///
/// 只在这里写一次：横幅和「工作区」chip 共用同一对色值（demo 的 `#eef4fb` / `#2a5c8a`）。
const ROLL_BG: u32 = 0xeef4fb;
const ROLL_FG: u32 = 0x2a5c8a;

/// 回滚后在历史行上挂的那颗 chip。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistChip {
    /// 最新那一版（引擎正在跑的那一版）。
    Current,
    /// 刚回滚到的这一版 —— 盘上现在是它，但引擎还没换。
    Workspace,
}

/// 历史列表的一行（纯数据，渲染与判据共用）。
///
/// `label` 已经定好：有 tag 用 tag，没 tag 回落 7 位短 sha（`HistoryItem::label()`）。
/// 客户端**不**在这一格造「v?」，也不把短 sha 拼成假版本号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistRow {
    pub(crate) hash: String,
    pub(crate) label: String,
    pub(crate) time: String,
    pub(crate) message: String,
    pub(crate) chip: Option<HistChip>,
    /// 行尾能不能点「回到这版」。当前版 / 工作区那版都是 `—`。
    pub(crate) can_rollback: bool,
}

/// 回滚之后的那一态（「已回到 vX（未发布）」横幅读它）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rolled {
    /// 回滚到的版本（盘上现在是它）。
    pub(crate) to_label: String,
    pub(crate) to_hash: String,
    /// 回滚前的最新版（引擎还在跑的那个）。
    pub(crate) from_label: String,
    pub(crate) from_hash: String,
    /// 引擎回包里的 `filesChanged`（相对仓根，原样）。
    pub(crate) files: Vec<String>,
}

/// 一次回滚确认层的内容。纯数据 —— 渲染只读它，判据（绿 / 红、按钮文案）也只读它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RollPlan {
    pub(crate) name: String,
    pub(crate) hash: String,
    pub(crate) label: String,
    pub(crate) time: String,
    pub(crate) message: String,
    /// 回滚前引擎跑的那一版（横幅 / 确认层「引擎」那行的对照）。
    pub(crate) current_label: String,
    /// 会被覆盖的草稿路径（`repo_pending` 里这个扩展名下的 `paths[]`）。
    pub(crate) draft_paths: Vec<String>,
}

/// 历史页的状态。**只有资源页持有**，不塞进 `Desktop`。
#[derive(Default)]
pub(crate) struct ExtHistoryState {
    /// 这一份历史属于哪个扩展（回包按名字对照，切走时旧回话要丢）。
    pub(crate) name: String,
    /// `None` = 还没拉到 / 拉失败；`Some(空)` 是明确知道「这个目录没有提交」。
    pub(crate) items: Option<Vec<HistoryItem>>,
    pub(crate) loading: bool,
    /// 引擎原文（404 `该版本不存在` / 409 `正在发布`）。不自己编话术。
    pub(crate) error: Option<String>,
    /// 整页开着没有。
    pub(crate) page: bool,
    /// 整页里选中的那一版（hash）。`None` = 用默认（上一版）。
    pub(crate) sel: Option<String>,
    /// 回滚请求在飞。
    pub(crate) rolling: bool,
    /// 回滚完成后的那一态（横幅 + 撤销都读它）。
    pub(crate) rolled: Option<Rolled>,
    /// 回滚确认层要干的那件事（`Confirm` 里只放 act，具体内容在这儿）。
    pub(crate) plan: Option<RollPlan>,
    /// 这一份历史是**按多大 limit 拉回来的**。整页要「全部」，详情段只要最近几条；
    /// 两者共用一个 `items` 时，段头的「N 版」会把 50 条截断说成「全部 N 版」（评审 C1）。
    pub(crate) limit: usize,
}

impl ExtHistoryState {
    /// 换选中 / 刷新：先把旧结果清掉，标上 loading。
    /// 清掉是必须的 —— 否则详情会先拿上一个扩展的历史画一帧（那是**别人的**时间线）。
    pub(crate) fn begin(&mut self, name: &str) {
        if self.name != name {
            self.items = None;
            self.sel = None;
            self.rolled = None;
            self.page = false;
            self.plan = None;
            self.limit = 0;
        }
        self.name = name.to_string();
        self.loading = true;
        self.error = None;
    }

    /// 收到回包。名字对不上就是上一轮的残响 —— 丢掉，返回 `false`。
    pub(crate) fn finish(
        &mut self,
        name: &str,
        limit: usize,
        got: Result<Vec<HistoryItem>, String>,
    ) -> bool {
        if self.name != name {
            return false;
        }
        self.loading = false;
        self.limit = limit;
        match got {
            Ok(items) => {
                self.items = Some(items);
                self.error = None;
            }
            Err(e) => {
                self.items = None;
                self.error = Some(e);
            }
        }
        true
    }

    /// 进整页：默认选中**上一版**（回滚最常干的事），只有一版时选它自己。
    pub(crate) fn open_page(&mut self) {
        self.page = true;
        if self.sel.is_none() {
            self.sel = self.default_sel();
        }
    }

    /// 回详情。返回 `true` = 这个 Esc 归它（已经不在整页上就返回 `false`，让下一层收）。
    pub(crate) fn close_page(&mut self) -> bool {
        if !self.page {
            return false;
        }
        self.page = false;
        self.plan = None;
        true
    }

    pub(crate) fn select(&mut self, hash: &str) {
        self.sel = Some(hash.to_string());
    }

    fn default_sel(&self) -> Option<String> {
        let items = self.items.as_ref()?;
        // 上一版 = 索引 1；只有一版就选第 0 条。
        items
            .get(if items.len() > 1 { 1 } else { 0 })
            .map(|h| h.hash.clone())
    }

    /// 整页底部条选中那一版（默认值也走这里，避免「没点过就画不出来」）。
    pub(crate) fn selected(&self) -> Option<HistRow> {
        let items = self.items.as_ref()?;
        let rows = history_rows(items, self.rolled.as_ref());
        match self.sel.as_deref() {
            Some(hash) => rows.into_iter().find(|r| r.hash == hash),
            None => {
                let hash = self.default_sel()?;
                rows.into_iter().find(|r| r.hash == hash)
            }
        }
    }

    /// 「引擎现在跑的是哪一版」—— 横幅那句「引擎跑的还是 vY」的唯一来源。
    ///
    /// **口径（协议里只有这一条证据）**：引擎没有「我装载的是哪一版」这种端点，
    /// `GET /v1/extensions` 的 `items[].version` 说的是**盘上清单**的版本（回滚之后盘上
    /// 变了、引擎没变，所以它恰恰是错的那个）。可用的证据只有一条：历史第一版 =
    /// 最后一次提交 = 引擎装载的那一份（发布才换版）。所以：
    ///
    /// - 已经回滚过（`rolled` 有值）→ 用那次记下的 `from_*`：回滚**不发布**，引擎还是它；
    /// - 否则 → 历史第一版（新到旧，引擎已排好，客户端不重排）。
    ///
    /// 回滚目标**就是**当前版时（`can_rollback == false` 的那一行点不了），这条口径也
    /// 不会被推翻：`from` 记的是回滚前那一版，不会跟着 `to` 一起变（评审 C5）。
    pub(crate) fn engine_version(&self) -> (String, String) {
        if let Some(r) = self.rolled.as_ref() {
            return (r.from_label.clone(), r.from_hash.clone());
        }
        match self.items.as_ref().and_then(|i| i.first()) {
            Some(h) => (h.label(), h.hash.clone()),
            None => ("—".to_string(), String::new()),
        }
    }

    /// 回包条数正好等于这次拉的 `limit` → 后面可能还有（不翻页，但也不假装拉全了）。
    /// 拉失败 / 还没拉到时 `limit` 是 0，不成立。
    pub(crate) fn truncated(&self) -> bool {
        self.limit > 0 && self.items.as_ref().is_some_and(|i| i.len() >= self.limit)
    }

    /// 发布之后横幅消失（历史等下一次 `history` 拉，客户端不自己插一条）。
    pub(crate) fn clear_rolled(&mut self) {
        self.rolled = None;
    }

    /// **发布结果**决定横幅去留（评审 C3）。
    ///
    /// 只有「扩展仓 + 发布真的成功」才收蓝色横幅：点「发布这次回滚 ›」只负责开面板，
    /// 失败 / 取消 / 发的是别的仓都不该让「已回到 vX（未发布）」和「撤销」凭空消失。
    /// 返回 `true` = 这一次把横幅收掉了（调用方据此决定要不要重拉历史）。
    pub(crate) fn after_publish(&mut self, repo: nous_engine::resource::Repo, ok: bool) -> bool {
        if ok && repo == nous_engine::resource::Repo::Extensions && self.rolled.is_some() {
            self.clear_rolled();
            return true;
        }
        false
    }
}

// ── 纯函数（渲染与单测共用）────────────────────────────────────────────

/// 一屏历史 → 列表行。`rolled` 有值时：那一版挂「工作区」、且不能再点（原地回滚无意义）。
pub(crate) fn history_rows(items: &[HistoryItem], rolled: Option<&Rolled>) -> Vec<HistRow> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let is_rolled = rolled.is_some_and(|r| r.to_hash == item.hash);
        let chip = if is_rolled {
            Some(HistChip::Workspace)
        } else if i == 0 && rolled.is_none() {
            // 回滚之后「最新版」不再是引擎正在跑的版本 —— 那颗「当前」chip 得让位。
            Some(HistChip::Current)
        } else {
            None
        };
        out.push(HistRow {
            hash: item.hash.clone(),
            label: item.label(),
            time: short_time(item.at.as_deref()),
            message: item.message.clone(),
            chip,
            // 当前版 / 工作区那版都不可点；其余都能（含回滚后的「最新版」= 撤销那条路）。
            can_rollback: chip.is_none(),
        });
    }
    out
}

/// 详情段头那句。N 是**引擎给的条数**，不是「最近 3 行」的 3。
///
/// `truncated` = 回包条数正好等于这次拉的 `limit` —— 也就是说后面可能还有，
/// 这时候不许写「全部 N 版」（那是在替引擎撒谎），写「最近 N 版（更多未列）」
/// （评审 C1；整页按 500 拉，返回满 500 才算截断）。
pub(crate) fn section_title(n: usize, truncated: bool) -> String {
    if truncated {
        format!("最近 {n} 版（更多未列）›")
    } else {
        format!("全部 {n} 版 ›")
    }
}

/// 详情段的脚注：基准口径写在脸上（只列动过这个目录的 commit）。
pub(crate) fn section_note() -> &'static str {
    "只列动过这个目录的 commit（同一仓里的技能 / 提示词提交不混进来）。"
}

/// 详情段只画最近 3 行。
pub(crate) fn section_rows(items: &[HistoryItem]) -> &[HistoryItem] {
    &items[..items.len().min(3)]
}

/// 整页底部条那句：「已选 v1.1.0 · 11-28 21:40 · 修：盘满时不再静默丢行」。
pub(crate) fn page_foot(row: &HistRow) -> String {
    format!("已选 {} · {} · {}", row.label, row.time, row.message)
}

/// 回滚后横幅：**两件事分开说** —— 盘上是什么、引擎还在跑什么。
pub(crate) fn roll_banner(rolled: &Rolled) -> String {
    format!(
        "已回到 {}（未发布）—— 引擎跑的还是 {}",
        rolled.to_label, rolled.from_label
    )
}

/// 回滚确认层：一次点击 → 一份 plan。
///
/// `draft_paths` 是**已经过滤好的**这个扩展的草稿路径（见 [`draft_paths`]）：
/// 确认层只负责「要不要红框」，不负责从 `repo_pending` 里挑。
pub(crate) fn roll_confirm_plan(row: &HistRow, current_label: &str, draft_paths: Vec<String>) -> RollPlan {
    RollPlan {
        name: String::new(),
        hash: row.hash.clone(),
        label: row.label.clone(),
        time: row.time.clone(),
        message: row.message.clone(),
        current_label: current_label.to_string(),
        draft_paths,
    }
}

/// 撤销（回到 vY）的那份 plan。与「回到这版」**同一条来源**取草稿路径：
/// 撤销本身也是一次 checkout，盘上这时可能又有新草稿（评审 C2）。
///
/// `draft_paths` 是调用方从当前 `repo_pending` 过滤好的这个扩展的路径
/// （[`draft_paths`]）；空 = 盘上干净 = 绿按钮，非空 = 红框 + 「仍然回滚」。
pub(crate) fn undo_roll_plan(rolled: &Rolled, name: &str, draft_paths: Vec<String>) -> RollPlan {
    let row = HistRow {
        hash: rolled.from_hash.clone(),
        label: rolled.from_label.clone(),
        time: String::new(),
        message: String::new(),
        chip: None,
        can_rollback: true,
    };
    let mut plan = roll_confirm_plan(&row, &rolled.to_label, draft_paths);
    plan.name = name.to_string();
    plan
}

/// 有草稿 = 危险按钮（红「仍然回滚」）；没有 = 绿「回到这版」。
pub(crate) fn roll_is_danger(plan: &RollPlan) -> bool {
    !plan.draft_paths.is_empty()
}

pub(crate) fn roll_yes_label(plan: &RollPlan) -> &'static str {
    if roll_is_danger(plan) {
        "仍然回滚"
    } else {
        "回到这版"
    }
}

/// 确认层的三行影响：落点 / 引擎 / 连带。
pub(crate) fn roll_impact_lines(plan: &RollPlan, name: &str) -> [(String, String); 3] {
    [
        (
            "落点".to_string(),
            format!(
                "盘上 {name}/ 这个目录被覆盖成 {}，不 commit、不 push —— 停在工作区等你点发布。",
                plan.label
            ),
        ),
        (
            "引擎".to_string(),
            format!(
                "发布前跑的还是 {}，行为不变。",
                plan.current_label
            ),
        ),
        (
            "连带".to_string(),
            "引用它的触发器跑的就是回滚后的版本（重新发布后才生效）。".to_string(),
        ),
    ]
}

/// 红框那三行：标题 / 逐条路径 / 脚注。
pub(crate) fn draft_box(plan: &RollPlan) -> (String, Vec<String>, String) {
    (
        format!(
            "你的 {} 处改动会被这一版的快照覆盖，找不回来",
            plan.draft_paths.len()
        ),
        plan.draft_paths.clone(),
        "想留下就先「发布」或把文件拷出去；这里没有自动 stash。".to_string(),
    )
}

/// `repo_pending` 里属于这个扩展的路径（相对仓根，`<ext>/index.js` 这种）。
///
/// 只认 `name` 对得上的那个 unit：同一个仓里别的扩展的草稿不该被这条回滚吓到，
/// 仓级簿记（`artifacts/` / 几个索引 JSON）也不算 —— 它们跟这条扩展的目录无关。
pub(crate) fn draft_paths(pending: &RepoPending, name: &str) -> Vec<String> {
    let wanted = name.trim().trim_matches('/');
    pending
        .units
        .iter()
        .filter(|u| u.name.trim().trim_matches('/') == wanted)
        .flat_map(|u| u.paths.iter().cloned())
        .collect()
}

/// ISO 时间 → 列表上那一格：今天给 `今天 09:14`，更早给 `11-28 21:40`。
/// 引擎没给 / 给的不是时间：`—`（不拿别的时间填，跟会话列表同规矩）。
pub(crate) fn short_time(at: Option<&str>) -> String {
    short_time_with(at, chrono::Local::now())
}

/// 同上，但「今天」由调用方给 —— 单测要能钉死一个日子。
pub(crate) fn short_time_with(at: Option<&str>, now: chrono::DateTime<chrono::Local>) -> String {
    let Some(at) = at else { return "—".to_string() };
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(at) else {
        return "—".to_string();
    };
    let local = parsed.with_timezone(&chrono::Local);
    if local.date_naive() == now.date_naive() {
        local.format("今天 %H:%M").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

// ── 动作 ───────────────────────────────────────────────────────────────

impl Desktop {
    /// 进详情时拉一次这个扩展的历史。`limit` 是「拉多少条」：详情段要够画 3 行，
    /// 整页要「全部」（[`PAGE_LIMIT`]）。整页另拉一次更大的 limit —— 复用详情那一趟
    /// 的 50 条会把超出的版本静默截掉，而段头还写着「N 版」（评审 C1）。
    ///
    /// 404 / 网络错：`items = None` + `error` 原文 —— 段里那句话是「这条不在私库里」，
    /// 不是「还没发布过」。两个都叫「没历史」就没法查了。
    pub(crate) fn load_ext_history(
        &mut self,
        name: String,
        limit: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else { return };
        let Some(handle) = crate::TOKIO.get().cloned() else { return };
        self.resources.hist.begin(&name);
        cx.notify();
        let req_name = name.clone();
        cx.spawn(async move |this, cx| {
            let got = handle
                .spawn(async move { engine.repo_history("extend", &req_name, limit).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                let done = match got {
                    Ok(Ok(h)) => this.resources.hist.finish(&name, limit, Ok(h.items)),
                    Ok(Err(e)) => this
                        .resources
                        .hist
                        .finish(&name, limit, Err(engine_error_text(e))),
                    Err(e) => this
                        .resources
                        .hist
                        .finish(&name, limit, Err(format!("任务挂了：{e}"))),
                };
                if done {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 进整页：先按 [`PAGE_LIMIT`] 重拉一次，再开页。
    ///
    /// 「全部 N 版」这句话只有在**真的拉全**时才成立。详情那一趟是 50 条，
    /// 整页直接复用它就是「说了全部，实际只给了 50」（评审 C1）。
    pub(crate) fn ext_history_open_page(&mut self, cx: &mut Context<Self>) {
        let name = self.resources.hist.name.clone();
        if name.is_empty() {
            return;
        }
        self.resources.hist.open_page();
        cx.notify();
        self.load_ext_history(name, PAGE_LIMIT, cx);
    }

    /// 点历史行上的「回到这版」：先摆确认层（草稿路径从当前段的仓探针里取）。
    pub(crate) fn ext_history_ask_rollback(&mut self, row: HistRow, cx: &mut Context<Self>) {
        if !row.can_rollback {
            return;
        }
        if self.resources.hist.rolling {
            return;
        }
        let name = self.resources.hist.name.clone();
        if name.is_empty() {
            return;
        }
        // 草稿路径：当前段仓探针里的 `pending`（进详情时已经拉过一次）。
        // 没拉到 = 不知道 → 空（确认层按干净态画）。**不猜**一个非空来吓人。
        let draft = self
            .resources
            .probe[crate::resources::Section::Extensions.slot()]
            .pending
            .as_ref()
            .map(|p| draft_paths(p, &name))
            .unwrap_or_default();
        // 「引擎跑的还是 vX」的来源只有一处（`engine_version` 的注释写了这条口径）：
        // 回滚过就用横幅里记下的 from，否则用历史第一版。
        let (current_label, _) = self.resources.hist.engine_version();
        let mut plan = roll_confirm_plan(&row, &current_label, draft);
        plan.name = name.clone();
        self.resources.hist.plan = Some(plan);
        self.resources.confirm = Some(crate::resource_write::Confirm {
            kind: crate::resource_write::Kind::Ext,
            name,
            entry: None,
            act: crate::resource_write::ConfirmAct::Rollback,
            busy: false,
            err: None,
            // 回滚是单条动作，不是批量三条 —— 条数恒 0（`Confirm::is_batch` 才是判据）。
            batch_count: 0,
        });
        cx.notify();
    }

    /// 确认层点了「回到这版 / 仍然回滚」。
    ///
    /// `POST /v1/repos/extend/rollback` → 停在工作区。**不发发布**：
    /// 回滚之后要人看一眼再点（decisions 2026-12-05）。
    pub(crate) fn ext_history_rollback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.resources.hist.plan.clone() else { return };
        if let Some(reason) = self.endpoint_disabled_reason("POST", "/v1/repos/extend/rollback") {
            if let Some(c) = self.resources.confirm.as_mut() {
                c.err = Some(reason);
            }
            cx.notify();
            return;
        }
        let Some(engine) = self.engine.clone() else {
            if let Some(c) = self.resources.confirm.as_mut() {
                c.err = Some("还没连上引擎".to_string());
            }
            cx.notify();
            return;
        };
        self.resources.hist.rolling = true;
        if let Some(c) = self.resources.confirm.as_mut() {
            c.busy = true;
            c.err = None;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let name = plan.name.clone();
            let hash = plan.hash.clone();
            let res = handle
                .spawn(async move { engine.rollback("extend", &name, &hash).await })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.resources.hist.rolling = false;
                match res {
                    Ok(Ok(out)) => {
                        // 「回滚前引擎跑的那一版」用**发请求之前**取到的那个（`plan.current_label`
                        // 与 `engine_version` 同源）；这里不再拿 `items.first()` 现算一次 ——
                        // 那是第二份口径，而且 `items` 可能已经被这期间的一趟刷新换掉了。
                        let (from_label, from_hash) = this.resources.hist.engine_version();
                        this.resources.hist.rolled = Some(Rolled {
                            to_label: plan.label.clone(),
                            to_hash: plan.hash.clone(),
                            from_label: if from_label == "—" {
                                plan.current_label.clone()
                            } else {
                                from_label
                            },
                            from_hash,
                            files: out.files_changed.clone(),
                        });
                        this.resources.hist.plan = None;
                        this.resources.hist.page = false;
                        this.resources.confirm = None;
                        // 盘上变了：草稿数 / 列表行尾的「N 处待发布」要按新快照重算。
                        this.load_resources(true, cx);
                        this.load_ext_history(plan.name.clone(), DETAIL_LIMIT, cx);
                        this.notify(
                            format!("已回到 {}（工作区 · 未发布）", plan.label),
                            crate::app::NoticeKind::Info,
                            cx,
                        );
                        let _ = window;
                    }
                    Ok(Err(e)) => {
                        // 404 / 409 原文进确认层（界面不自己编话术）。
                        if let Some(c) = this.resources.confirm.as_mut() {
                            c.busy = false;
                            c.err = Some(engine_error_text(e));
                        }
                    }
                    Err(e) => {
                        if let Some(c) = this.resources.confirm.as_mut() {
                            c.busy = false;
                            c.err = Some(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 回滚后横幅上的「撤销（回到 vY）」= 再回滚一次，目标就是回滚前那一版。
    pub(crate) fn ext_history_undo(&mut self, cx: &mut Context<Self>) {
        let Some(rolled) = self.resources.hist.rolled.clone() else { return };
        if rolled.from_hash.is_empty() || self.resources.hist.rolling {
            return;
        }
        // 撤销**也走确认层**，而且草稿框按**当前盘上状态**算（评审 C2）。
        // 以前这里传 `Vec::new()`：撤销永远绿按钮、永远不点名盘上草稿 —— 而撤销本身
        // 就是一次 checkout，盘上这时可能又有新草稿（回滚之后本来就是「有 diff 没发布」
        // 的状态）。那正是 decisions 2026-12-05 第 3 条要堵的后门。
        let name = self.resources.hist.name.clone();
        let draft = self
            .resources
            .probe[crate::resources::Section::Extensions.slot()]
            .pending
            .as_ref()
            .map(|p| draft_paths(p, &name))
            .unwrap_or_default();
        let plan = undo_roll_plan(&rolled, &name, draft);
        self.resources.hist.plan = Some(plan);
        self.resources.confirm = Some(crate::resource_write::Confirm {
            kind: crate::resource_write::Kind::Ext,
            name: self.resources.hist.name.clone(),
            entry: None,
            act: crate::resource_write::ConfirmAct::Rollback,
            busy: false,
            err: None,
            // 回滚是单条动作，不是批量三条 —— 条数恒 0（`Confirm::is_batch` 才是判据）。
            batch_count: 0,
        });
        cx.notify();
    }

    /// 回滚后横幅上的「发布这次回滚 ›」：走既有的发布面板（不在这一层重写发布）。
    ///
    /// **不在这里清横幅**（评审 C3）：点一下就清 = 一进发布面板蓝色横幅和「撤销」就没了，
    /// 发布失败 / 用户取消之后也回不来。清的时刻跟着**发布结果**走
    /// （`resource_publish` 成功那一处调 [`ExtHistoryState::clear_rolled`]）。
    pub(crate) fn ext_history_publish(&mut self, cx: &mut Context<Self>) {
        self.resource_open_publish(cx);
    }

    /// 整页的 Esc。返回 `true` = 这个 Esc 归历史页（别让下一层再收一遍）。
    pub(crate) fn ext_history_esc(&mut self, cx: &mut Context<Self>) -> bool {
        if self.resources.hist.page {
            self.resources.hist.close_page();
            cx.notify();
            return true;
        }
        false
    }
}

/// 非 2xx 只取引擎的 `{error}` 原文：界面那句红字不挂 `引擎 409：` 这种客户端包装。
pub(crate) fn engine_error_text(e: nous_engine::EngineError) -> String {
    match e {
        nous_engine::EngineError::Engine { message, .. } => message,
        other => other.to_string(),
    }
}

// ── 渲染 ───────────────────────────────────────────────────────────────

/// 详情正文末尾那一段。`None` = 这条扩展不该有历史（不在私库里 / 老引擎没有这条端点）。
///
/// 只对**在私库里发布过**的档位画历史行（判据在 [`kind_has_history`]）：
/// 内置 / 没装 / 旧 JS / 变体 / 已归档这几档没有「回到这版」的意义，
/// 段里留一句话说明，不画空表。
pub(crate) fn render_section(desk: &Desktop, can_rollback: bool, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.resources.hist;
    let mut block = div()
        .mt(t().d(4.))
        .pt(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(line_color()))
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .text_size(t().fs(12.))
                .text_color(rgb(text_color()))
                .font_weight(FontWeight::SEMIBOLD)
                .child("发布历史")
                // 入口挂在标题那一行的右端（demo：`refsec .h` 里的 `.more` 是 margin-left:auto）。
                // **只留一个入口**：以前左边写「发布历史」、右边又写「发布历史 · N 版 ›」，
                // 同一个动作在同一行出现两次（评审 C4）。标题只报名字，条数归入口那一句。
                .when_some(head_entry(st, can_rollback, cx), |el, entry| el.child(entry)),
        );

    if !can_rollback {
        return block
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child("这条不在私库里（内置 / 本机没装 / 加载失败），没有历史可回。"),
            )
            .into_any_element();
    }

    if st.loading && st.items.is_none() {
        return block
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child(Spinner::new().with_size(Size::Small).color(rgb(t().p.accent).into()))
                    .child("正在拉历史…"),
            )
            .into_any_element();
    }

    if let Some(err) = st.error.as_deref() {
        return block
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.danger))
                    .child(err.to_string()),
            )
            .into_any_element();
    }

    let Some(items) = st.items.as_ref() else {
        return block
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child("还没拉到历史。"),
            )
            .into_any_element();
    };

    if items.is_empty() {
        return block
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child("这个目录还没有提交 —— 发布一次才会有第一版。"),
            )
            .into_any_element();
    }

    let rows = history_rows(items, st.rolled.as_ref());
    for (i, item) in section_rows(items).iter().enumerate() {
        // 行的形状（版本号 / chip / 时间 / 文案 / 行尾）与整页共用 `history_row`。
        let row = rows.get(i).cloned();
        block = block.child(history_row(desk, item, row.as_ref(), false, cx));
    }
    block = block.child(
        div()
            .mt(t().d(2.))
            .text_size(t().fs(10.5))
            .text_color(rgb(t().p.faint))
            .child(section_note()),
    );
    block.into_any_element()
}

/// 段头右侧那个「发布历史 · N 版 ›」入口（点它进整页）。
fn head_entry(st: &ExtHistoryState, can_rollback: bool, cx: &mut Context<Desktop>) -> Option<AnyElement> {
    if !can_rollback {
        return None;
    }
    let n = st.items.as_ref().map(|i| i.len()).unwrap_or(0);
    if n == 0 {
        return None;
    }
    Some(
        div()
            .id("ext-hist-open")
            .ml_auto()
            .text_size(t().fs(11.5))
            .font_weight(FontWeight::NORMAL)
            .text_color(rgb(t().p.accent_fg))
            .cursor_pointer()
            .child(section_title(n, st.truncated()))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                // 进整页 = 按大 limit 重拉一次（「全部」那句话要经得起看）。
                this.ext_history_open_page(cx);
            }))
            .into_any_element(),
    )
}

/// 一行历史。`in_page` 只影响选中底色（整页里才有「选中」这件事）。
fn history_row(
    desk: &Desktop,
    item: &HistoryItem,
    row: Option<&HistRow>,
    in_page: bool,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let st = &desk.resources.hist;
    let label = item.label();
    let chip = row.and_then(|r| r.chip);
    let can_rollback = row.map(|r| r.can_rollback).unwrap_or(false);
    let selected = in_page && st.sel.as_deref() == Some(item.hash.as_str());
    let is_current = chip == Some(HistChip::Current);

    let mut el = div()
        .id(ElementId::Name(format!("ext-hist-{}", item.hash).into()))
        .flex()
        .items_center()
        .gap(t().d(9.))
        .px(t().d(8.))
        .py(t().d(6.))
        .rounded(t().r(7.))
        .when(selected, |el| el.bg(rgb(ROLL_BG)))
        .when(is_current && !selected, |el| el.bg(rgb(t().p.accent_soft)))
        .when(!selected && !is_current, |el| el.hover(|h| h.bg(rgb(t().p.hover))))
        .child(
            div()
                .min_w(t().d(56.))
                .font_family("JetBrainsMono")
                .text_size(t().fs(11.5))
                .text_color(rgb(text_color()))
                .child(label),
        );

    if let Some(chip) = chip {
        let (text, color, border) = match chip {
            HistChip::Current => ("当前", t().p.accent_fg, t().p.accent),
            HistChip::Workspace => ("工作区", ROLL_FG, ROLL_FG),
        };
        el = el.child(
            div()
                .px(t().d(4.))
                .rounded(t().r(4.))
                .border(t().d(1.))
                .border_color(rgb(border))
                .bg(rgb(t().p.panel))
                .text_size(t().fs(10.))
                .text_color(rgb(color))
                .child(text),
        );
    }

    el = el
        .child(
            div()
                .min_w(t().d(82.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.faint))
                .child(short_time(item.at.as_deref())),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .child(item.message.clone()),
        );

    let go = if !can_rollback {
        div()
            .ml_auto()
            .text_size(t().fs(11.))
            .text_color(rgb(t().p.faint))
            .child("—")
            .into_any_element()
    } else {
        let row_now = row.cloned();
        div()
            .id(ElementId::Name(format!("ext-hist-go-{}", item.hash).into()))
            .ml_auto()
            .text_size(t().fs(11.))
            .text_color(rgb(t().p.warn))
            .cursor_pointer()
            .hover(|h| h.underline())
            .child("回到这版")
            // 整页里整行也能点（= 选中）：行尾这一下只该回滚，不该顺手改选中。
            .on_click(|_: &ClickEvent, _, cx: &mut App| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(row) = row_now.clone() {
                    this.ext_history_ask_rollback(row, cx);
                }
            }))
            .into_any_element()
    };
    el = el.child(go);

    // 整页里点整行 = 选中（行尾的「回到这版」单独挂点击，`stop_propagation` 由子节点先吃）。
    if in_page {
        let hash = item.hash.clone();
        el = el.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.resources.hist.select(&hash);
            cx.notify();
        }));
    }
    el.into_any_element()
}

/// 整页：全宽列表 + 底部条。`Esc` / 「← 回详情」返回（Esc 在 `app.rs` 的按键链里）。
pub(crate) fn render_page(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.resources.hist;
    let name = st.name.clone();
    let rows = st.items.as_ref().map(|i| history_rows(i, st.rolled.as_ref()));

    let mut head = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(14.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .text_size(t().fs(14.5))
                .text_color(rgb(text_color()))
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{name} · 发布历史")),
        );
    if let Some(rows) = rows.as_ref() {
        head = head.child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(if st.truncated() {
                    // 「全部 N 版」只有在真拉全时才成立（评审 C1）。
                    format!("最近 {} 版（更多未列）· 只含动过这个目录的 commit", rows.len())
                } else {
                    format!("{} 版 · 只含动过这个目录的 commit", rows.len())
                }),
        );
    }
    head = head.child(
        div()
            .id("ext-hist-back")
            .ml_auto()
            .flex()
            .items_center()
            .h(t().d(24.))
            .px(t().d(10.))
            .rounded(t().r(6.))
            .border(t().d(1.))
            .border_color(rgb(line_color()))
            .bg(rgb(t().p.panel))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.text_2))
            .hover(|h| h.bg(rgb(t().p.hover)))
            .child("← 回详情")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.resources.hist.close_page();
                cx.notify();
            })),
    );

    let mut list = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(t().d(0.))
        .overflow_hidden()
        .px(t().d(14.))
        .py(t().d(10.));

    if st.loading && st.items.is_none() {
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .child(Spinner::new().with_size(Size::Small).color(rgb(t().p.accent).into()))
                .child("正在拉历史…"),
        );
    } else if let Some(err) = st.error.as_deref() {
        list = list.child(
            div()
                .text_size(t().fs(12.))
                .text_color(rgb(t().p.danger))
                .child(err.to_string()),
        );
    } else if let Some(items) = st.items.as_ref() {
        if items.is_empty() {
            list = list.child(
                div()
                    .text_size(t().fs(12.))
                    .text_color(rgb(muted()))
                    .child("这个目录还没有提交 —— 发布一次才会有第一版。"),
            );
        } else {
            let rows_all = rows.clone().unwrap_or_default();
            for (i, item) in items.iter().enumerate() {
                list = list.child(history_row(desk, item, rows_all.get(i), true, cx));
            }
            list = list.child(
                div()
                    .mt(t().d(8.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.faint))
                    .child("取的是私库 `git log -- <ext>/`；一次发布一版，版本号就是发布时打的 tag（没打 tag 的旧提交回落短 sha）。"),
            );
        }
    }

    // 底部条：选中版 + 「回到这版」。没有可选的行就不画（空历史 / 拉失败）。
    let mut foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(line_color()))
        .bg(rgb(t().p.panel))
        .text_size(t().fs(12.))
        .text_color(rgb(muted()));
    match st.selected() {
        Some(row) => {
            foot = foot.child(
                div()
                    .flex_1()
                    .min_w(t().d(0.))
                    .text_color(rgb(t().p.text_2))
                    .child(page_foot(&row)),
            );
            if row.can_rollback {
                let busy = st.rolling;
                foot = foot.child(
                    div()
                        .id("ext-hist-page-go")
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(t().d(27.))
                        .px(t().d(14.))
                        .rounded(t().r(7.))
                        .bg(rgb(if busy { t().p.disabled } else { t().p.accent }))
                        .text_size(t().fs(12.5))
                        .text_color(rgb(t().p.on_accent))
                        .when(!busy, |el| el.hover(|h| h.bg(rgb(t().p.accent_hover))))
                        .child(if busy { "回滚中…" } else { "回到这版" })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(row) = this.resources.hist.selected() {
                                this.ext_history_ask_rollback(row, cx);
                            }
                        })),
                );
            }
        }
        None => {
            foot = foot.child(div().flex_1().child("—"));
        }
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(head)
        .child(list)
        .child(foot)
        .into_any_element()
}

/// 回滚后的蓝色横幅（详情头部按钮行下方、正文上方；跟 amber 那条互斥 —— 蓝色优先）。
pub(crate) fn render_roll_banner(desk: &Desktop, cx: &mut Context<Desktop>) -> Option<AnyElement> {
    let st = &desk.resources.hist;
    let rolled = st.rolled.as_ref()?;
    let busy = st.rolling;
    Some(
        div()
            .id("ext-hist-banner")
            .mt(t().d(2.))
            .px(t().d(12.))
            .py(t().d(9.))
            .rounded(t().r(8.))
            .bg(rgb(ROLL_BG))
            .flex()
            .items_center()
            .gap(t().d(8.))
            .flex_wrap()
            .text_size(t().fs(12.))
            .text_color(rgb(ROLL_FG))
            .child(format!("{}。看一眼，确认没问题再点发布。", roll_banner(rolled)))
            .child(div().w(t().d(8.)))
            .child(
                div()
                    .id("ext-hist-publish")
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .underline()
                    .child(if busy { "回滚中…" } else { "发布这次回滚 ›" })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.ext_history_publish(cx);
                    })),
            )
            .child(div().w(t().d(8.)))
            .child(
                div()
                    .id("ext-hist-undo")
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .underline()
                    .child(format!("撤销（回到 {}）", rolled.from_label))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.ext_history_undo(cx);
                    })),
            )
            .into_any_element(),
    )
}

/// 回滚确认层（460 宽，压在整页上面）。`Confirm::act == Rollback` 时由
/// `resource_write::render_confirm` 分派到这里。
pub(crate) fn render_roll_confirm(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(c) = desk.resources.confirm.as_ref() else {
        return div().into_any_element();
    };
    let Some(plan) = desk.resources.hist.plan.as_ref() else {
        return div().into_any_element();
    };
    let busy = c.busy || desk.resources.hist.rolling;
    let err = c.err.clone();
    let danger = roll_is_danger(plan);
    let name = plan.name.clone();
    let impact = roll_impact_lines(plan, &name);
    let (draft_head, draft_lines, draft_note) = draft_box(plan);
    let sub = format!(
        "{name} 目录 ← {} 的快照（{} · {}）",
        plan.label, plan.time, plan.message
    );

    let mut card = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(460.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .shadow_lg()
        .child(
            div()
                .text_size(t().fs(14.5))
                .text_color(rgb(text_color()))
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("回到 {}？", plan.label)),
        )
        .child(
            div()
                .text_size(t().fs(12.))
                .text_color(rgb(muted()))
                .child(sub),
        );

    // 三行影响：落点 / 引擎 / 连带。
    let mut impact_box = div()
        .flex()
        .flex_col()
        .gap(t().d(2.))
        .p(t().d(11.))
        .rounded(t().r(9.))
        .border(t().d(1.))
        .border_color(rgb(line_color()))
        .text_size(t().fs(12.))
        .text_color(rgb(t().p.text_2));
    for (k, v) in impact {
        impact_box = impact_box.child(
            div()
                .flex()
                .gap(t().d(7.))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(text_color()))
                        .child(k),
                )
                .child(div().flex_1().min_w(t().d(0.)).child(v)),
        );
    }
    card = card.child(impact_box);

    // 有草稿：红框点名会丢哪些文件（不做自动 stash，文案写清楚）。
    if danger {
        let mut box_el = div()
            .flex()
            .flex_col()
            .gap(t().d(2.))
            .p(t().d(11.))
            .rounded(t().r(9.))
            .border(t().d(1.))
            .border_color(rgb(0xf0c9c7))
            .bg(rgb(t().p.danger_soft))
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(t().p.danger_fg))
                    .child(draft_head),
            );
        for path in draft_lines {
            box_el = box_el.child(
                div()
                    .font_family("JetBrainsMono")
                    .text_size(t().fs(11.5))
                    .text_color(rgb(0x8a3a38))
                    .child(format!("M {path}")),
            );
        }
        box_el = box_el.child(
            div()
                .mt(t().d(4.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(draft_note),
        );
        card = card.child(box_el);
    }

    if let Some(e) = err {
        card = card.child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(e),
        );
    }

    card = card.child(
        div()
            .flex()
            .justify_end()
            .gap(t().d(8.))
            .child(
                div()
                    .id("res-confirm-no")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(t().d(28.))
                    .px(t().d(10.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(line_color()))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.text_2))
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .child("取消")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        // 确认层的唯一出口：plan 也在那边一起收（不在这里再改一次）。
                        this.resource_confirm_no(cx);
                    })),
            )
            .child(
                div()
                    .id("res-confirm-yes")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(t().d(28.))
                    .px(t().d(14.))
                    .rounded(t().r(7.))
                    .bg(rgb(if busy {
                        t().p.disabled
                    } else if danger {
                        t().p.danger
                    } else {
                        t().p.accent
                    }))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.on_accent))
                    .when(!busy, |el| el.hover(|h| h.opacity(0.9)))
                    .child(if busy { "回滚中…" } else { roll_yes_label(plan) })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.ext_history_rollback(window, cx);
                    })),
            ),
    );

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(t().p.scrim))
        .child(card)
        .into_any_element()
}

/// 哪些档位画历史行（= 这些扩展在私库里、发布过，回滚有意义）。
///
/// `On` / `Stopped` / `Rebuild` 都是**源码根里已发布的**那批 —— 进程起没起来、
/// 协议同不同代，都不影响「回到上一版」这件事（回滚是 git 动作，不碰进程）。
/// 以前只认 `On`，于是「我按了停止」的扩展（Desk-A9 从 `Failed` 里单出来的那档）
/// 与「需重编」的扩展在详情里被写成「这条不在私库里（内置 / 本机没装 / 加载失败），
/// 没有历史可回」—— 两句话都不真。
pub(crate) fn kind_has_history(kind: crate::resources::ExtKind) -> bool {
    matches!(
        kind,
        crate::resources::ExtKind::On
            | crate::resources::ExtKind::Stopped
            | crate::resources::ExtKind::Rebuild
    )
}
