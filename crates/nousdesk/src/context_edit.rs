//! Desk-A6R3（#95）：上下文条目级管理的**挑选态 / 请求装配 / 回执口径**（纯逻辑）。
//!
//! 选中的 demo 是 `demo/desk-a6r-selective` 的**方案 01「目录勾选」**：目录列进入
//! 勾选模式、底部一条批量条；行内 ⊘ 即点即生效。它和 #92 票面用户原始设计
//! （单删 / 勾选 / 目录列灰化合并）逐条对应，理由记在 `decisions.md`。
//!
//! ## 这一层管什么 / 不管什么
//!
//! | 这里 | 消费方 |
//! | --- | --- |
//! | [`build`]：轮 → 正文条目、连续同成因灰轮 → 灰带 | `nav_ui.rs`（画带 / 勾选）、`app.rs`（发请求） |
//! | [`stats`]：在上下文 / 已排除 / reset 之前 的条数 | 目录底栏一行摘要 |
//! | [`Picking`]：勾选模式与选中的 entry id | 目录行勾选框、底部批量条 |
//! | [`ContextEdit::step`]：一次动作 → 本地态 / 一次 POST / 一句停下的理由 | 鼠标点击与键盘 Action 的**唯一**判定口 |
//! | [`ContextEdit::begin`] / [`settle`](ContextEdit::settle)：幂等锚 + 回执 → 一句话 | `app.rs` 的 HTTP 那一侧 |
//!
//! **不算状态**：灰态一律来自 #94 的投影（`contextExcluded` / `contextExcludedBy`
//! 与 `snapshot.context.startEntryId`），这里只读 `Entry` 和 `NavRound` 上已经算好的
//! `gray` / `gray_segment` / `excluded`，不存第二份排除表；写成功之后也不在本机改灰态
//! （引擎的 `entry_appended` 帧一帧就到，`history::project_context_edit` 落账）。
//!
//! **restore 不回传 messages**：本机只发 `{action, entryIds, requestId}`，
//! 原始 `model` 由引擎从库里读（`wire.md` 的 `POST …/context/exclusions` 节）。
//!
//! 首版语义照内核 Nous#167 / #168：忙时 **409、不排队**；同 `requestId` 重放原样回
//! 第一次回执；`entryId == 0` = 这一批没有任何状态变化（不是错误，也不是第一条）。

use std::collections::{BTreeSet, HashMap};

use nous_engine::types::Entry;
use nous_engine::{ContextAction, EngineError, refusal_of};

use crate::history::{Kind, classify};
use crate::session_nav::{GrayCause, NavDay, gray_cause};

/// 一轮里**可以当排除 / 恢复目标**的条目（引擎只认正文：user / assistant / tool-result）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RoundIds {
    /// 这一轮的正文条目（含已经灰的）—— 「N 条」与整段恢复的取样面。
    pub all: Vec<i64>,
    /// 还在上下文里的正文（可以排除的）。
    pub open: Vec<i64>,
    /// 被条目级排除的正文（可以 restore 的；reset 段不算）。
    pub restoreable: Vec<i64>,
}

/// 一条灰带：**连续、同成因**的灰轮（#94 已经算好 `gray_segment`，这里只分组）。
///
/// 画法照 demo 01：一条带头 + 展开后的轮；成因不同或中间夹着非灰轮就断段
/// （两种成因的恢复方式完全不同，不许并成一条）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Band {
    /// #94 的段号（`NavRound::gray_segment`）：同一段共用一个号。
    pub segment: usize,
    pub cause: GrayCause,
    /// 段里的轮序号（`NavRound::index`），按目录顺序。
    pub rounds: Vec<usize>,
    /// 段里第一条正文条目数（「N 轮 · X 条」里的 X 是全部正文，不只是灰的）。
    pub entries: usize,
    /// 这段里可 restore 的条目（`Excluded` 段的全部正文；`Reset` 段为空）。
    pub restoreable: Vec<i64>,
}

impl Band {
    /// 「3–5 轮」里那两个号（目录序号从 1 起算，和行上的 `idx + 1` 一致）。
    pub fn span(&self) -> (usize, usize) {
        let first = self.rounds.first().copied().unwrap_or(0);
        let last = self.rounds.last().copied().unwrap_or(first);
        (first + 1, last + 1)
    }
}

/// 会话的派生面：每轮的目标集合 + 灰带。**全部从 #94 投影现算**，不存。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Map {
    pub rounds: HashMap<usize, RoundIds>,
    pub bands: Vec<Band>,
    /// 全历史里当前在上下文中的正文（可排除）。
    pub open: BTreeSet<i64>,
    /// 全历史里被条目级排除的正文（可 restore）。
    pub restoreable: BTreeSet<i64>,
}

impl Map {
    pub fn band(&self, segment: usize) -> Option<&Band> {
        self.bands.iter().find(|band| band.segment == segment)
    }
}

/// 正文条目的 id（引擎的 id 是数字；其它形状拿不到就跳过 —— 不发一个假 id 出去）。
fn id_of(entry: &Entry) -> Option<i64> {
    entry.id.as_i64()
}

/// 这一条算不算「可排除的正文」。
fn is_target(kind: Kind) -> bool {
    matches!(kind, Kind::User | Kind::Assistant | Kind::Tool)
}

/// 把目录的轮摊平，按 entry 顺序给每轮算出它的 span 末尾。
///
/// `NavRound::entry_index` 是「这一轮第一条公开 entry 在 `entries` 里的下标」；
/// 一轮的 span 到**下一轮第一条**为止（边界 entry 落在上一轮 span 的尾部，
/// 分类时自然被滤掉）。
fn spans(entries: &[Entry], days: &[NavDay]) -> Vec<(NavRoundRef, usize)> {
    let mut rounds: Vec<(usize, usize)> = days
        .iter()
        .flat_map(|day| day.rounds.iter())
        .map(|round| (round.index, round.entry_index))
        .collect();
    rounds.sort_by_key(|(_, at)| *at);
    rounds
        .iter()
        .enumerate()
        .map(|(ix, (index, start))| {
            let end = rounds
                .get(ix + 1)
                .map(|(_, next)| *next)
                .unwrap_or(entries.len());
            (
                NavRoundRef {
                    index: *index,
                    start: *start,
                },
                end.max(*start),
            )
        })
        .collect()
}

/// `spans` 里用的最小形状（只关心轮序号与起点）。
struct NavRoundRef {
    index: usize,
    start: usize,
}

/// 现算派生面：每轮的目标集合 + 连续同成因灰带。
pub fn build(entries: &[Entry], days: &[NavDay], context_start: Option<i64>) -> Map {
    let mut map = Map::default();
    let segments: HashMap<usize, Option<usize>> = days
        .iter()
        .flat_map(|day| day.rounds.iter())
        .map(|round| (round.index, round.gray_segment))
        .collect();
    let causes: HashMap<usize, Option<GrayCause>> = days
        .iter()
        .flat_map(|day| day.rounds.iter())
        .map(|round| (round.index, round.gray))
        .collect();

    let mut open_band: Option<Band> = None;
    let mut flush = |open: &mut Option<Band>, map: &mut Map| {
        if let Some(band) = open.take() {
            map.bands.push(band);
        }
    };

    for (round, end) in spans(entries, days) {
        let mut ids = RoundIds::default();
        for entry in &entries[round.start.min(entries.len())..end.min(entries.len())] {
            if !is_target(classify(&entry.kind)) {
                continue;
            }
            let Some(id) = id_of(entry) else { continue };
            ids.all.push(id);
            match gray_cause(entry, context_start) {
                None => {
                    ids.open.push(id);
                    map.open.insert(id);
                }
                Some(GrayCause::Excluded) => {
                    ids.restoreable.push(id);
                    map.restoreable.insert(id);
                }
                Some(GrayCause::Reset) => {}
            }
        }

        let segment = segments.get(&round.index).copied().flatten();
        let cause = causes.get(&round.index).copied().flatten();
        match (segment, cause) {
            (Some(segment), Some(cause)) => {
                let same = open_band
                    .as_ref()
                    .is_some_and(|band| band.segment == segment);
                if !same {
                    flush(&mut open_band, &mut map);
                    open_band = Some(Band {
                        segment,
                        cause,
                        rounds: Vec::new(),
                        entries: 0,
                        restoreable: Vec::new(),
                    });
                }
                if let Some(band) = open_band.as_mut() {
                    band.rounds.push(round.index);
                    band.entries += ids.all.len();
                    band.restoreable.extend(ids.restoreable.iter().copied());
                }
            }
            _ => flush(&mut open_band, &mut map),
        }
        map.rounds.insert(round.index, ids);
    }
    flush(&mut open_band, &mut map);
    map
}

/// 目录底栏那行摘要的计数（**只数正文**：审计 / 内部 record / 边界都不算）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// 当前在模型上下文里的正文条数。
    pub in_context: usize,
    /// 被条目级排除的正文条数（能 restore）。
    pub excluded: usize,
    /// 在上下文起点之前的正文条数（reset / compaction 下界，只能 fork）。
    pub reset: usize,
}

pub fn stats(entries: &[Entry], context_start: Option<i64>) -> Stats {
    let mut out = Stats::default();
    for entry in entries {
        if !is_target(classify(&entry.kind)) {
            continue;
        }
        match gray_cause(entry, context_start) {
            None => out.in_context += 1,
            Some(GrayCause::Excluded) => out.excluded += 1,
            Some(GrayCause::Reset) => out.reset += 1,
        }
    }
    out
}

/// 勾选模式与选中的 entry id。**纯内存的「我眼下选中了谁」**，不是事实。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Picking {
    pub on: bool,
    pub selected: BTreeSet<i64>,
}

impl Picking {
    /// 进 / 出勾选模式。退出时清空选择（「取消」不该留一批看不见的勾）。
    pub fn toggle(&mut self) -> bool {
        self.on = !self.on;
        if !self.on {
            self.selected.clear();
        }
        self.on
    }

    pub fn exit(&mut self) {
        self.on = false;
        self.selected.clear();
    }

    /// 一个勾选框（一轮 / 一条）：「全勾着就全取消，否则全勾上」。返回勾上后的状态。
    pub fn toggle_all(&mut self, ids: &[i64]) -> bool {
        let all = self.all(ids);
        for id in ids {
            if all {
                self.selected.remove(id);
            } else {
                self.selected.insert(*id);
            }
        }
        !all
    }

    /// 这些条目是不是都勾着。空集合**不算**勾着（没有可勾的东西就不该画成已勾）。
    pub fn all(&self, ids: &[i64]) -> bool {
        !ids.is_empty() && ids.iter().all(|id| self.selected.contains(id))
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    pub fn ids(&self) -> Vec<i64> {
        self.selected.iter().copied().collect()
    }
}

/// 一次上下文管理的动作。**鼠标与键盘走同一个判定**（[`ContextEdit::step`]），
/// 所以能力关掉时「没点击」和「键盘 Action 被拦」是同一条结论，不是两处各判一遍。
///
/// 键盘那一路是 `/context`（`commands::Action::Context`，`/` 面板里 ↵）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// 进 / 出勾选模式（目录右上「选择」、`/context`）。
    Picking,
    /// 目录行内 ⊘：排除**这一轮**（`round` 是 `NavRound::index`）。
    ExcludeRound(usize),
    /// 底部「排除所选」。
    ExcludeSelected,
    /// 底部「恢复所选」。
    RestoreSelected,
    /// 单个目标的 restore（气泡上的「恢复」、灰带的「恢复整段」）。
    Restore(Vec<i64>),
    /// Esc / 「取消」：退出勾选模式并清空选择。
    Clear,
}

/// 一次动作要发出去的请求（一次调用 = 一次提交，批量全成或全不成）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub action: ContextAction,
    pub entry_ids: Vec<i64>,
}

/// [`ContextEdit::step`] 的结论：动本地态 / 真发请求 / 停下并说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// 只动本地状态（进出勾选模式 / 清选择）。
    Local,
    /// 真发一次 `POST …/context/exclusions`。
    Post(Plan),
    /// 不发请求，给一句话（能力灰 / 没勾 / 都已经灰了 / reset 段没得 restore）。
    Stop(String),
}

/// 上下文管理的**全部本地状态 + 唯一判定口**。
///
/// 灰态不在这里（那是 #94 的投影）；这里只有「勾选模式 / 选中了谁 / 上一次回执 /
/// 幂等锚」。重启就该没。
#[derive(Debug, Default)]
pub struct ContextEdit {
    pub picking: Picking,
    /// 一次只发一个：上一个还在飞就不再发（界面上按钮同时灰着）。
    pub inflight: bool,
    /// 上一次请求的锚：**同一批同一动作重发用同一个 `requestId`**（忙时 409 之后
    /// 重试不落第二条审计），换了内容或动作就换新锚。
    anchor: Option<Anchor>,
    /// 上一次回执（界面上的那一行）。
    pub last: Option<Reply>,
}

impl ContextEdit {
    /// 一次动作 → 本地态 / 一次 POST / 一句停下的理由。
    ///
    /// `gate` 是**能力门的理由原文**（`Desktop::disabled_reason`）：`Some` 一律不动
    /// —— 鼠标与键盘都从这里被拦（`Clear` 例外：Esc 永远能退出）。
    pub fn step(&mut self, act: Act, map: &Map, gate: Option<&str>) -> Step {
        if let Some(reason) = gate
            && !matches!(act, Act::Clear)
        {
            return Step::Stop(reason.to_string());
        }
        match act {
            Act::Clear => {
                self.picking.exit();
                Step::Local
            }
            Act::Picking => {
                self.picking.toggle();
                Step::Local
            }
            Act::ExcludeRound(round) => {
                let Some(ids) = map.rounds.get(&round) else {
                    return Step::Stop("这一轮已经不在目录里（历史刚刷新过）".into());
                };
                if ids.open.is_empty() {
                    return Step::Stop(
                        "这一轮没有可排除的正文（已经排除，或在 reset 边界之前）".into(),
                    );
                }
                Step::Post(Plan {
                    action: ContextAction::Exclude,
                    entry_ids: ids.open.clone(),
                })
            }
            Act::ExcludeSelected => self.selected_plan(map, ContextAction::Exclude),
            Act::RestoreSelected => self.selected_plan(map, ContextAction::Restore),
            Act::Restore(ids) => {
                let targets: Vec<i64> = ids
                    .into_iter()
                    .filter(|id| map.restoreable.contains(id))
                    .collect();
                if targets.is_empty() {
                    return Step::Stop(no_restore());
                }
                Step::Post(Plan {
                    action: ContextAction::Restore,
                    entry_ids: targets,
                })
            }
        }
    }

    /// 勾选那一批能不能发：按动作取「可排除 / 可恢复」的子集，空就停下说明。
    fn selected_plan(&self, map: &Map, action: ContextAction) -> Step {
        if self.picking.is_empty() {
            return Step::Stop("先勾选几轮（目录右上「选择」）".into());
        }
        let wanted = match action {
            ContextAction::Exclude => &map.open,
            ContextAction::Restore => &map.restoreable,
        };
        let targets: Vec<i64> = self
            .picking
            .selected
            .iter()
            .filter(|id| wanted.contains(id))
            .copied()
            .collect();
        if targets.is_empty() {
            return Step::Stop(match action {
                ContextAction::Exclude => {
                    "所选的条目都已经在排除里 / 在 reset 边界之前".into()
                }
                ContextAction::Restore => no_restore(),
            });
        }
        Step::Post(Plan {
            action,
            entry_ids: targets,
        })
    }
}

/// reset 段（及「本来就没被排除」的条目）不能 restore：只能说清它能怎么办。
fn no_restore() -> String {
    "所选里没有可 restore 的条目（reset 边界之前的只能 fork / 往回翻）".into()
}

/// 一次写请求的幂等锚：**同一批同一动作 = 同一个 `requestId`**。
///
/// 忙时 409 之后重试、回包丢了再发，都拿同一串锚 —— 引擎把重放回成第一次的回执，
/// 不落第二条审计（坑.md 99）。换了内容 / 换了动作就换新锚（那是另一次决定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub action: ContextAction,
    pub entry_ids: Vec<i64>,
    pub request_id: String,
}

impl Anchor {
    fn plan(&self) -> Plan {
        Plan {
            action: self.action,
            entry_ids: self.entry_ids.clone(),
        }
    }
}

/// 一次写请求的结局 —— 变成界面上**那一句话**（tone 决定颜色）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// 引擎铸了一条审计 entry（`entryId` 非 0）。
    Excluded { entry_id: i64, count: usize },
    Restored { entry_id: i64, count: usize },
    /// `entryId == 0`：这一批没有任何状态变化（不是错误，也不是「第一条」）。
    NoChange { count: usize },
    /// 400 / 404 / 409 的拆包（`message` 是引擎原文，不翻译）。
    Refused {
        status: u16,
        message: String,
        gaps: usize,
    },
    /// 连不上 / 5xx / JSON 解不动：没有结论。
    Failed { message: String },
}

/// 这句话该怎么画：成功（绿）/ 没变化（灰）/ 失败（红）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Danger,
}

impl Reply {
    pub fn tone(&self) -> Tone {
        match self {
            Self::Excluded { .. } | Self::Restored { .. } => Tone::Ok,
            Self::NoChange { .. } => Tone::Warn,
            Self::Refused { .. } | Self::Failed { .. } => Tone::Danger,
        }
    }

    /// 成功 = 引擎真铸了一条审计 entry。**`NoChange` 不算**（当时就没变化）。
    pub fn settled(&self) -> bool {
        matches!(self, Self::Excluded { .. } | Self::Restored { .. })
    }

    /// 界面上的那一句。引擎原文逐字串在里面，不翻译、不改写。
    pub fn text(&self) -> String {
        match self {
            Self::Excluded { entry_id, count } => {
                format!("已排除 {count} 条 · 审计 #{entry_id}")
            }
            Self::Restored { entry_id, count } => {
                format!("已恢复 {count} 条 · 审计 #{entry_id}")
            }
            Self::NoChange { count } => format!(
                "没有任何状态变化（{count} 条都已经在排除里）—— 引擎没铸新审计 entry"
            ),
            // 忙时**不排队**：这是首版语义，别在文案里说成「已排队 / 稍后自动生效」。
            Self::Refused { status: 409, message, .. } => format!(
                "会话正忙（409）：这一轮跑完再发 —— 不排队。引擎原文：{message}"
            ),
            Self::Refused {
                status: 400,
                message,
                gaps,
            } if *gaps > 0 => format!(
                "请求不合法（400）：工具调用组只选了一半，缺口 {gaps} 条（同组必须同批同态）。引擎原文：{message}"
            ),
            Self::Refused {
                status: 404,
                message,
                ..
            } => format!("会话不存在（404）：引擎原文：{message}"),
            // 拿不到 400/404/409 的拆包（401 / 5xx / 反代）＝ 引擎那一侧没结论；
            // 和「一个字节都没发出去」（`Failed`：网络 / 任务挂了）分开说。
            Self::Refused { status, message, .. } => {
                format!("引擎失败（{status}）：{message}")
            }
            Self::Failed { message } => format!("没发出去：{message}"),
        }
    }
}

impl ContextEdit {
    /// 要发就发：把 [`Plan`] 变成一个带锁的 [`Anchor`]。`None` = 上一个还在飞。
    ///
    /// `fresh` 是调用方**新铸**的锚（`requestId`），只在此前没发过同一批时用。
    /// 同一批同一动作重发（忙时 409 / 回包丢了）**复用**那串锚。
    pub fn begin(&mut self, plan: Plan, fresh: impl Into<String>) -> Option<Anchor> {
        if self.inflight {
            return None;
        }
        let request_id = match &self.anchor {
            Some(held) if held.action == plan.action && held.entry_ids == plan.entry_ids => {
                held.request_id.clone()
            }
            _ => fresh.into(),
        };
        let anchor = Anchor {
            action: plan.action,
            entry_ids: plan.entry_ids.clone(),
            request_id,
        };
        self.anchor = Some(anchor.clone());
        self.inflight = true;
        Some(anchor)
    }

    /// 任务本身挂了（不是引擎拒绝）：不再算「在飞」。锚**留着** —— 人再点一次
    /// 就是同一个锚（一次决定只落一条审计）。
    pub fn abandon(&mut self) {
        self.inflight = false;
    }

    /// 回执落地：变成一句话。
    ///
    /// - 成功（`entryId != 0`）与「没有任何变化」：清掉勾选（这一事办完了），
    ///   锚也清掉（下一次是新决定）；
    /// - 忙时 409 / 别的拒绝：**锚留着**（重试同一批就该是同一串锚）。
    ///
    /// 灰态不在这里改 —— 引擎的 `entry_appended` 帧会到，`history` 那一层落账。
    pub fn settle(
        &mut self,
        anchor: &Anchor,
        got: Result<nous_engine::ContextExclusionsReceipt, EngineError>,
    ) -> Reply {
        self.inflight = false;
        let count = anchor.entry_ids.len();
        let reply = match got {
            Ok(receipt) => {
                self.anchor = None;
                self.picking.selected.clear();
                if receipt.entry_id == 0 {
                    Reply::NoChange { count }
                } else {
                    match anchor.action {
                        ContextAction::Exclude => Reply::Excluded {
                            entry_id: receipt.entry_id,
                            count,
                        },
                        ContextAction::Restore => Reply::Restored {
                            entry_id: receipt.entry_id,
                            count,
                        },
                    }
                }
            }
            Err(err) => match refusal_of(&err) {
                Some(refusal) => Reply::Refused {
                    status: refusal.status,
                    message: refusal.message,
                    gaps: refusal.gaps.len(),
                },
                // 有状态码但不在 400/404/409 里（401 / 5xx / 反代）：引擎那一侧的说法
                // 原样留着；网络 / URL 拼不起来才是真的「没发出去」。
                None => match &err {
                    EngineError::Engine {
                        status, message, ..
                    } => Reply::Refused {
                        status: *status,
                        message: message.clone(),
                        gaps: 0,
                    },
                    _ => Reply::Failed {
                        message: err.to_string(),
                    },
                },
            },
        };
        self.last = Some(reply.clone());
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_nav::build_nav;
    use serde_json::json;

    fn entry(id: i64, kind: &str, text: &str) -> Entry {
        Entry {
            id: json!(id),
            kind: kind.into(),
            text: if text.is_empty() {
                None
            } else {
                Some(text.into())
            },
            parent: None,
            extra: HashMap::new(),
        }
    }

    /// 引擎投影形状：被 50 号审计条目排除。
    fn gray(mut entry: Entry, by: i64) -> Entry {
        entry
            .extra
            .insert("contextExcluded".into(), serde_json::Value::Bool(true));
        entry
            .extra
            .insert("contextExcludedBy".into(), json!(by));
        entry
    }

    fn map_of(entries: &[Entry], context_start: Option<i64>) -> Map {
        let days = build_nav(entries, &HashMap::new(), None, false, context_start);
        build(entries, &days, context_start)
    }

    /// 三个整轮都被同一条审计排除：目录画**一条**带（3 轮 6 条），不是三块。
    #[test]
    fn 连续同成因的灰轮合并成一条带() {
        let es = vec![
            gray(entry(1, "pi.user", "一"), 50),
            gray(entry(2, "pi.assistant", "答一"), 50),
            gray(entry(3, "pi.user", "二"), 50),
            gray(entry(4, "pi.assistant", "答二"), 50),
            gray(entry(5, "pi.user", "三"), 50),
            gray(entry(6, "pi.assistant", "答三"), 50),
        ];
        let map = map_of(&es, None);
        assert_eq!(map.bands.len(), 1, "同成因且连续 → 一条带");
        let band = &map.bands[0];
        assert_eq!(band.cause, GrayCause::Excluded);
        assert_eq!(band.rounds, vec![0, 1, 2]);
        assert_eq!(band.entries, 6);
        assert_eq!(band.restoreable.len(), 6, "这 6 条都能 restore");
        assert_eq!(band.span(), (1, 3), "「1–3 轮」按目录序号从 1 起算");
    }

    /// 成因不同（reset 段 vs 条目排除）或中间夹了一轮非灰，都是**另一条**带。
    #[test]
    fn 成因不同或夹着非灰轮就断段() {
        let es = vec![
            entry(1, "pi.user", "旧"),
            entry(2, "pi.assistant", "旧答"),
            gray(entry(3, "pi.user", "灰一"), 50),
            gray(entry(4, "pi.assistant", "灰一答"), 50),
            entry(5, "pi.user", "在上下文里"),
            entry(6, "pi.assistant", "答"),
            gray(entry(7, "pi.user", "灰二"), 51),
            gray(entry(8, "pi.assistant", "灰二答"), 51),
        ];
        let map = map_of(&es, Some(3));
        let causes: Vec<GrayCause> = map.bands.iter().map(|band| band.cause).collect();
        assert_eq!(
            causes,
            vec![GrayCause::Reset, GrayCause::Excluded, GrayCause::Excluded],
            "reset 段单独一条；两段 Excluded 中间夹着非灰轮 → 两条"
        );
        assert_ne!(
            map.bands[1].segment, map.bands[2].segment,
            "夹了非灰轮就换段号"
        );
        assert!(map.bands[0].restoreable.is_empty(), "reset 段没有可 restore 的");
        assert_eq!(map.bands[2].restoreable.len(), 2);
    }

    /// 部分排除的轮**不画成整轮灰**，但这一轮的可排除 / 可恢复集合要分得清。
    #[test]
    fn 部分排除的轮不算灰带但条数分得清() {
        let es = vec![
            entry(1, "pi.user", "问"),
            gray(entry(2, "pi.assistant", "答（被排除）"), 50),
            entry(3, "pi.tool-result", "输出"),
        ];
        let map = map_of(&es, None);
        assert!(map.bands.is_empty(), "一轮里只有一条灰 → 不是灰轮");
        let round = &map.rounds[&0];
        assert_eq!(round.all, vec![1, 2, 3]);
        assert_eq!(round.open, vec![1, 3], "只有还在上下文里的能再排除");
        assert_eq!(round.restoreable, vec![2]);
        assert_eq!(stats(&es, None).excluded, 1);
    }

    /// 计数只数正文：审计记录、内部 record、上下文边界都不进那三个数。
    #[test]
    fn 计数只数正文条目() {
        let es = vec![
            entry(1, "pi.user", "问"),
            entry(2, "pi.assistant", "答"),
            entry(3, "pi.tool-result", "输出"),
            entry(4, "pi.reset", "handoff: 继续"),
            entry(5, "pi.context-edit", ""),
            entry(6, "pi.live", "{\"checkpoint\":{}}"),
        ];
        let got = stats(&es, None);
        assert_eq!(
            got,
            Stats {
                in_context: 3,
                excluded: 0,
                reset: 0
            }
        );
    }

    /// 勾选框的语义：全勾着再点一下 = 全取消；空集合不算勾着。
    #[test]
    fn 勾选框全勾再点一下取消() {
        let mut picking = Picking::default();
        assert!(!picking.all(&[1, 2]), "空集合不算勾着");
        assert!(picking.toggle_all(&[1, 2]), "第一次点 → 全勾上");
        assert!(picking.all(&[1, 2]));
        assert_eq!(picking.len(), 2);
        assert!(!picking.toggle_all(&[1, 2]), "再点一下 → 全取消");
        assert!(picking.is_empty());
    }

    /// 退出勾选模式要清空选择：不然「取消」之后还留着一批看不见的勾。
    #[test]
    fn 退出勾选模式清空选择() {
        let mut picking = Picking::default();
        picking.toggle();
        picking.toggle_all(&[1, 2]);
        assert!(!picking.toggle(), "再点「勾选中」→ 退出");
        assert!(picking.selected.is_empty());
        assert!(picking.ids().is_empty());
    }

    /// 行内 ⊘：一次请求只带**这一轮的正文条目**（审计记录 / 边界不是目标），
    /// 而且**只发还在上下文里的**（已经灰的不重复发）。
    #[test]
    fn 单条排除只发这一轮的正文条目() {
        let es = vec![
            entry(1, "pi.user", "问"),
            entry(2, "pi.assistant", "答"),
            gray(entry(3, "pi.tool-result", "输出（已排除）"), 50),
            entry(4, "pi.context-edit", ""),
        ];
        let map = map_of(&es, None);
        let mut ctx = ContextEdit::default();
        match ctx.step(Act::ExcludeRound(0), &map, None) {
            Step::Post(plan) => {
                assert_eq!(plan.action, ContextAction::Exclude);
                assert_eq!(
                    plan.entry_ids,
                    vec![1, 2],
                    "只有还在上下文里的正文；审计记录不是目标，已灰的不重复发"
                );
            }
            other => panic!("这一轮还有可排除的正文，不该停下：{other:?}"),
        }
    }

    /// 整轮都已经灰了：不发一个注定「没有任何变化」的请求，直接说一句为什么。
    #[test]
    fn 整轮都在排除里就不发请求() {
        let es = vec![
            gray(entry(1, "pi.user", "问"), 50),
            gray(entry(2, "pi.assistant", "答"), 50),
        ];
        let map = map_of(&es, None);
        let mut ctx = ContextEdit::default();
        match ctx.step(Act::ExcludeRound(0), &map, None) {
            Step::Stop(text) => assert!(text.contains("没有可排除"), "要说清为什么：{text}"),
            other => panic!("整轮已灰不该发请求：{other:?}"),
        }
    }

    /// 勾两轮 → **一条**批量请求（目标升序；一次调用 = 一次提交）。
    #[test]
    fn 勾选两轮只发一条批量请求() {
        let es = vec![
            entry(1, "pi.user", "一"),
            entry(2, "pi.assistant", "答一"),
            entry(3, "pi.user", "二"),
            entry(4, "pi.assistant", "答二"),
        ];
        let map = map_of(&es, None);
        let mut ctx = ContextEdit::default();
        assert_eq!(ctx.step(Act::Picking, &map, None), Step::Local);
        ctx.picking.toggle_all(&[1, 2]);
        ctx.picking.toggle_all(&[3, 4]);
        match ctx.step(Act::ExcludeSelected, &map, None) {
            Step::Post(plan) => {
                assert_eq!(plan.action, ContextAction::Exclude);
                assert_eq!(plan.entry_ids, vec![1, 2, 3, 4], "两轮进同一条请求");
            }
            other => panic!("勾了四条就该发一次：{other:?}"),
        }
    }

    /// restore 只带**条目级排除**的条目：reset 边界之前的虽然也灰，但不进请求
    /// （它没有可恢复的原始 model，只能 fork）。
    #[test]
    fn restore_只带条目级排除的条目() {
        let es = vec![
            entry(1, "pi.user", "旧问"),
            entry(2, "pi.assistant", "旧答"),
            gray(entry(3, "pi.user", "灰问"), 50),
            gray(entry(4, "pi.assistant", "灰答"), 50),
        ];
        let map = map_of(&es, Some(3));
        let mut ctx = ContextEdit::default();
        ctx.picking.toggle();
        ctx.picking.toggle_all(&[1, 2, 3, 4]);
        match ctx.step(Act::RestoreSelected, &map, None) {
            Step::Post(plan) => {
                assert_eq!(plan.action, ContextAction::Restore);
                assert_eq!(plan.entry_ids, vec![3, 4], "reset 段不好 restore");
            }
            other => panic!("有两条能恢复，不该停下：{other:?}"),
        }
    }

    /// 选中的都在 reset 边界之前：没有可 restore 的，说清「只能 fork」。
    #[test]
    fn reset_段没有可恢复的条目() {
        let es = vec![
            entry(1, "pi.user", "旧问"),
            entry(2, "pi.assistant", "旧答"),
            entry(3, "pi.user", "新问"),
        ];
        let map = map_of(&es, Some(3));
        let mut ctx = ContextEdit::default();
        ctx.picking.toggle();
        ctx.picking.toggle_all(&[1, 2]);
        match ctx.step(Act::RestoreSelected, &map, None) {
            Step::Stop(text) => assert!(
                text.contains("reset") && text.contains("fork"),
                "要说清 reset 段只能 fork：{text}"
            ),
            other => panic!("reset 段没有可恢复条目：{other:?}"),
        }
    }

    /// 能力声明 false / 缺省时：**每一个写动作都被拦**（鼠标没点击、键盘 `/context`
    /// 回同一句话），且不动本地勾选态。Esc 例外 —— 人总得能退出来。
    #[test]
    fn 能力关掉时写动作全被拦() {
        let es = vec![entry(1, "pi.user", "问"), entry(2, "pi.assistant", "答")];
        let map = map_of(&es, None);
        let mut ctx = ContextEdit::default();
        let reason = "服务端未声明这个功能";
        for act in [
            Act::Picking,
            Act::ExcludeRound(0),
            Act::ExcludeSelected,
            Act::RestoreSelected,
            Act::Restore(vec![1]),
        ] {
            match ctx.step(act.clone(), &map, Some(reason)) {
                Step::Stop(text) => assert_eq!(text, reason, "理由照抄能力表：{act:?}"),
                other => panic!("能力关掉时 {act:?} 不许动：{other:?}"),
            }
        }
        assert!(!ctx.picking.on, "被拦的动作不许把勾选模式打开");
        assert_eq!(
            ctx.step(Act::Clear, &map, Some(reason)),
            Step::Local,
            "Esc 永远能退出来"
        );
    }

    /// 什么都没勾就点「排除所选」：不发一个空请求。
    #[test]
    fn 没勾选就点排除所选只说一句话() {
        let es = vec![entry(1, "pi.user", "问")];
        let map = map_of(&es, None);
        let mut ctx = ContextEdit::default();
        match ctx.step(Act::ExcludeSelected, &map, None) {
            Step::Stop(text) => assert!(text.contains("先勾选"), "要告诉人先勾：{text}"),
            other => panic!("空选择不该发请求：{other:?}"),
        }
    }

    fn receipt(request_id: &str, entry_id: i64, ids: Vec<i64>) -> nous_engine::ContextExclusionsReceipt {
        nous_engine::ContextExclusionsReceipt {
            request_id: request_id.into(),
            status: "done".into(),
            entry_id,
            entry_ids: ids,
            extra: HashMap::new(),
        }
    }

    fn plan(ids: &[i64]) -> Plan {
        Plan {
            action: ContextAction::Exclude,
            entry_ids: ids.to_vec(),
        }
    }

    /// 忙时 409 **不画成成功**：红字、说清「不排队」；勾选留着（等这一轮跑完再发）。
    #[test]
    fn 忙时_409_不画成成功() {
        let mut ctx = ContextEdit::default();
        ctx.picking.toggle();
        ctx.picking.toggle_all(&[11, 12]);
        let anchor = ctx.begin(plan(&[11, 12]), "ctx-1").unwrap();
        let got = ctx.settle(
            &anchor,
            Err(EngineError::Engine {
                status: 409,
                message: "会话正忙".into(),
                body: None,
            }),
        );
        assert_eq!(got.tone(), Tone::Danger, "409 不许用成功色");
        assert!(!got.settled(), "409 没落审计 entry");
        let text = got.text();
        assert!(text.contains("409") && text.contains("不排队"), "{text}");
        assert!(!text.contains("已排除"), "409 不许说成已排除：{text}");
        assert_eq!(ctx.picking.len(), 2, "勾选留着 —— 跑完重发就好");
        assert!(!ctx.inflight);
    }

    /// 成功回执：一句人话 + 清掉勾选 + 换新锚（下一次是另一个决定）。
    #[test]
    fn 成功之后清掉勾选并换新锚() {
        let mut ctx = ContextEdit::default();
        ctx.picking.toggle();
        ctx.picking.toggle_all(&[11]);
        let anchor = ctx.begin(plan(&[11]), "ctx-1").unwrap();
        let got = ctx.settle(&anchor, Ok(receipt("ctx-1", 50, vec![11])));
        assert_eq!(
            got,
            Reply::Excluded {
                entry_id: 50,
                count: 1
            }
        );
        assert_eq!(got.tone(), Tone::Ok);
        assert_eq!(got.text(), "已排除 1 条 · 审计 #50");
        assert!(ctx.picking.selected.is_empty(), "办完了就不留勾");
        ctx.picking.toggle_all(&[12]);
        let next = ctx.begin(plan(&[12]), "ctx-2").unwrap();
        assert_eq!(next.request_id, "ctx-2", "新一批用新锚");
    }

    /// 同一批同一动作重发（忙时 409 之后）拿回**同一串锚**；换了内容就换新锚。
    #[test]
    fn 同批重试用同一个幂等锚换了内容就换锚() {
        let mut ctx = ContextEdit::default();
        let first = ctx.begin(plan(&[11, 12]), "ctx-1").unwrap();
        assert_eq!(first.request_id, "ctx-1");
        // 还在飞：不再发第二发
        assert!(ctx.begin(plan(&[11, 12]), "ctx-2").is_none());
        ctx.settle(
            &first,
            Err(EngineError::Engine {
                status: 409,
                message: "会话正忙".into(),
                body: None,
            }),
        );
        let retry = ctx.begin(plan(&[11, 12]), "ctx-2").unwrap();
        assert_eq!(retry.request_id, "ctx-1", "重试带同一个锚，引擎不落第二条");
        ctx.settle(&retry, Ok(receipt("ctx-1", 0, vec![11, 12])));
        let other = ctx.begin(plan(&[11, 13]), "ctx-3").unwrap();
        assert_eq!(other.request_id, "ctx-3", "内容换了就是另一次决定");
    }

    /// `entryId == 0` = 没有任何状态变化（不是错误，也不是「第一条 entry」）。
    #[test]
    fn 回执_entryId_为零是没有任何变化() {
        let mut ctx = ContextEdit::default();
        let anchor = ctx.begin(plan(&[11, 12]), "ctx-1").unwrap();
        let got = ctx.settle(&anchor, Ok(receipt("ctx-1", 0, vec![11, 12])));
        assert_eq!(got, Reply::NoChange { count: 2 });
        assert_eq!(got.tone(), Tone::Warn, "既不是成功也不是失败");
        assert!(got.text().contains("没有任何状态变化"), "{}", got.text());
    }

    /// 400 且带 `gaps`：按引擎的缺口表报「工具调用组只选了一半」，不去解析 error 串。
    #[test]
    fn 工具组半选按引擎的_gaps_报缺口() {
        let mut ctx = ContextEdit::default();
        let anchor = ctx.begin(plan(&[27]), "ctx-1").unwrap();
        let body = serde_json::json!({
            "error": "工具调用组只选了一半",
            "gaps": [{ "callId": "call-7", "selectedEntryId": 27, "missingEntryId": 28 }]
        })
        .to_string();
        let got = ctx.settle(
            &anchor,
            Err(EngineError::Engine {
                status: 400,
                message: "工具调用组只选了一半".into(),
                body: Some(body),
            }),
        );
        assert_eq!(got.tone(), Tone::Danger);
        assert!(
            got.text().contains("缺口 1 条"),
            "缺口数从 gaps 数出来：{}",
            got.text()
        );
    }

    /// 会话不存在（404）与连不上（没有状态码）分开说：后者不是「你请求写错了」。
    #[test]
    fn 会话不存在与没连上分开说() {
        let mut ctx = ContextEdit::default();
        let anchor = ctx.begin(plan(&[11]), "ctx-1").unwrap();
        let missing = ctx.settle(
            &anchor,
            Err(EngineError::Engine {
                status: 404,
                message: "session not found".into(),
                body: None,
            }),
        );
        assert!(missing.text().contains("会话不存在（404）"), "{}", missing.text());
        let failed = ctx.settle(
            &anchor,
            Err(EngineError::Engine {
                status: 502,
                message: "bad gateway".into(),
                body: None,
            }),
        );
        assert!(failed.text().contains("引擎失败（502）"), "{}", failed.text());
    }
}
