//! 触发器「引用」宽层的**纯逻辑那一半**（Desk#69，demo `demo/trigger-refs/preview.html?plan=b`）。
//!
//! 为什么单独一个文件：`triggers.rs` 的 `State` 带一堆 GPUI `Entity`，`#[test]` 一展开就
//! 撞递归上限（`坑.md` 68）。这里只认引擎回包（`TriggerItem` / `TriggerAffected` / `Combo`），
//! 不认 `Context` / `Entity` —— 反向投影、概览那一行、影响面三列都能被 `#[test]` 直接钉住。
//!
//! 三条不许越线（AGENTS.md「协议是哑的」）：
//! 1. 反向清单是**纯投影**：拿既有 `GET /v1/combos/{section}` 回包的 `trigger` 字段过滤，
//!    不算状态、不缓存、不重排（引擎顺序原样）、**不按 `enabled` 过滤** —— 关着的组合也钉着它，
//!    删 / 改这个触发器之前要知道。
//! 2. `problem` / `enabled` / `affected` 全是引擎算的，客户端只摆字。
//! 3. 拉不到（404 / 老引擎没有 combos）就降级：**「没给」不许画成「没人用」**。

use nous_engine::triggers::{TriggerAffected, TriggerItem};
use nous_engine::types::Combo;

/// 反向清单为空时的那句（票面钉死，面板与宽层同一句）。
pub(crate) const EMPTY_USES: &str = "没人钉着它，只靠自己的 schedule 点火";
/// 正向两格（模板 / 点火名单）引擎都没给时的那句。
pub(crate) const NO_FORWARD: &str = "引用信息引擎没给";
/// 层底那句常驻提示：这一层只读、只摆。
pub(crate) const HINT_TEXT: &str = "反向清单是引擎 combos 回包的投影 · 客户端不算状态、不缓存";
/// 影响面表头上那枚标签：判定是引擎算的，Desk 不算 diff。
pub(crate) const ENGINE_TAG: &str = "引擎回包";

/// 参数那格字最长多少（820px 的右栏放得下，又不把状态列挤没）。
const PARAMS_MAX: usize = 72;

/// 一个组合（引擎说的状态，两格都是引擎给的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// `enabled` 且 `problem` 空。
    Running,
    /// `enabled=false`（引擎关的，不是我们猜的）。
    Off,
    /// `problem` 非空 —— 它自己坏了（模板没了 / 引用没了），跟这个触发器无关但要让人知道。
    Broken,
}

impl State {
    /// 行里那枚徽标的字。
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Running => "可跑",
            Self::Off => "关着",
            Self::Broken => "跑不起来",
        }
    }

    /// 坏了的给黄底（票面：坏行行内黄底 + 原因一行）。
    pub(crate) fn bad(self) -> bool {
        self == Self::Broken
    }
}

/// 反向清单里的一行：一个钉着这个触发器的组合。
///
/// 只搬引擎回包的三格（`params` / `session` / `enabled` + `problem`），不加派生字段 ——
/// 派生字段一多，界面就会开始自己判断，那时两边账就对不上了。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Use {
    pub name: String,
    /// 组合传的参数。引擎给 `null` → `None`（没传），不是空对象。
    pub params: Option<serde_json::Value>,
    pub session: Option<String>,
    pub enabled: bool,
    /// 引擎算的「为什么跑不起来」，空串 = 没报问题。**原文**，不翻译、不截句。
    pub problem: String,
}

impl Use {
    /// 参数那格字：`mode=digest · epoch=1767000000`（JSОN 原文，一个字不翻译）。
    /// 长过 [`PARAMS_MAX`] 就截断 —— 右栏是一行，不是段落。
    pub(crate) fn params_line(&self) -> String {
        let Some(value) = self.params.as_ref().filter(|v| !v.is_null()) else {
            return "没传参数".to_string();
        };
        let text = match value {
            serde_json::Value::Object(map) => map
                .iter()
                .map(|(k, v)| format!("{k}={}", scalar(v)))
                .collect::<Vec<_>>()
                .join(" · "),
            other => scalar(other),
        };
        if text.is_empty() {
            "没传参数".to_string()
        } else {
            crate::text_clip::clip(&text, PARAMS_MAX)
        }
    }

    /// 传了参数没有（底脚「M 个传了 params」与卡片脚计数用）。
    pub(crate) fn has_params(&self) -> bool {
        self.params
            .as_ref()
            .is_some_and(|v| !v.is_null() && !matches!(v, serde_json::Value::Object(m) if m.is_empty()))
    }

    /// 状态：引擎怎么说的就怎么显示（`problem` 优先于 `enabled`：跑不起来比关着更该先说）。
    pub(crate) fn state(&self) -> State {
        if !self.problem.trim().is_empty() {
            State::Broken
        } else if self.enabled {
            State::Running
        } else {
            State::Off
        }
    }
}

/// 反向投影：从 `GET /v1/combos/{section}` 的整份回包里挑出钉着 `code` 的那些。
///
/// - **顺序=引擎顺序**（清单里怎么排就怎么排，不按名字 / 状态重排）；
/// - `trigger` 是 `Option`：没钉任何触发器的组合不是我们的行；名字两边 `trim` 后逐字相等
///   （`repo-watch` 不许命中 `repo-watch-2`）；
/// - `enabled=false` / `problem` 非空**照留** —— 那些正是「删它之前要知道」的行。
pub(crate) fn reverse(combos: &[Combo], code: &str) -> Vec<Use> {
    let want = code.trim();
    combos
        .iter()
        .filter(|c| c.trigger.as_deref().map(str::trim) == Some(want))
        .map(|c| Use {
            name: c.name.clone(),
            params: c.params.clone(),
            session: c.session.clone(),
            enabled: c.enabled,
            problem: c.problem.clone(),
        })
        .collect()
}

/// 右栏底脚：`共 3 个 · 2 个传了 params`。
pub(crate) fn uses_hint(uses: &[Use]) -> String {
    let with_params = uses.iter().filter(|u| u.has_params()).count();
    format!("共 {} 个 · {with_params} 个传了 params", uses.len())
}

/// 面板里那一行概览：`被 3 个组合用 · 模板 preset / nightly · 点火 system/human`。
///
/// - 反向那一段只有**拉到过 combos** 才画（`uses=None` = 没拉到，不猜「没人用」）；
/// - 正向两格引擎没给就整段省掉；两段都省掉 → [`NO_FORWARD`]；
/// - 拉到但没人钉 → [`EMPTY_USES`]（票面钉死的那句）。
pub(crate) fn overview(item: &TriggerItem, uses: Option<&[Use]>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(uses) = uses {
        parts.push(if uses.is_empty() {
            EMPTY_USES.to_string()
        } else {
            format!("被 {} 个组合用", uses.len())
        });
    }
    if let Some(tpl) = item.template_ref.as_ref().filter(|t| !t.label().is_empty()) {
        parts.push(format!("模板 {}", tpl.label()));
    }
    let kinds = fire_kinds(&item.fires_allowed_by);
    if !kinds.is_empty() {
        parts.push(format!("点火 {}", kinds.join("/")));
    }
    if parts.is_empty() {
        NO_FORWARD.to_string()
    } else {
        parts.join(" · ")
    }
}

/// `firesAllowedBy` 的 kind 前缀，去重保序（`["system:cron","system:x","human:joe"]`
/// → `["system","human"]`）。
///
/// **只取 `:` 前那一截**：票面要的是「点名」不是铺满 —— 一串 `<kind>:<id>` 摆进 464px 的
/// 面板会截断，截断后写的是哪几个 id 反而看不出。逐个 actor 的原文在宽层左栏的 chip 里。
pub(crate) fn fire_kinds(allowed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in allowed {
        let kind = raw.split(':').next().unwrap_or("").trim();
        if kind.is_empty() || out.iter().any(|k| k == kind) {
            continue;
        }
        out.push(kind.to_string());
    }
    out
}

/// 宽层左栏的一个 actor chip（`firesAllowedBy` 的一项原文 + 它的 kind）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Actor {
    /// `<kind>:<id>` 原文，原样显示 —— 引擎的名单，Desk 不改写。
    pub raw: String,
    /// `:` 前那一截（小写）；没有 `:` 时就是整串。UI 按它上色。
    pub kind: String,
}

impl Actor {
    /// 认识的三类分色，其余走中性色（引擎以后多一种 actor 也不至于没颜色）。
    pub(crate) fn tone(&self) -> ActorTone {
        match self.kind.as_str() {
            "system" | "cron" | "event" => ActorTone::System,
            "agent" => ActorTone::Agent,
            "human" => ActorTone::Human,
            _ => ActorTone::Other,
        }
    }
}

/// chip 的色族（只有这一处映射，UI 不做第二遍 `match`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActorTone {
    System,
    Agent,
    Human,
    Other,
}

/// 逐个 actor（引擎顺序原样，不去重、不排序）。
pub(crate) fn actors(allowed: &[String]) -> Vec<Actor> {
    allowed
        .iter()
        .map(|raw| Actor {
            raw: raw.clone(),
            kind: raw.split(':').next().unwrap_or("").trim().to_lowercase(),
        })
        .collect()
}

/// 「引用」这一层的状态：**只存引擎最近一次回包**，不存派生结果。
///
/// 反向清单是 `GET /v1/combos/{section}` 的整份名单按 `trigger` 投影出来的 —— 所以缓存的是
/// 那一份名单，不是每个触发器的过滤结果（过滤是纯函数，随时能再算一遍）。清单刷新
/// （`load_trigger_list` / 发布 / 回滚 / 归档）时 `clear()`：组合可能跟着变了，
/// 拿旧名单画新清单就是「引用信息过期」而没人知道。
#[derive(Debug, Default)]
pub(crate) struct Refs {
    /// 整份组合名单；`None` = 没拉到 / 拉失败。
    pub roster: Option<Vec<Combo>>,
    pub loading: bool,
    /// 引擎原文（404 / 网络）。有错就先不画反向清单 —— **也不假装「没人用」**。
    pub error: Option<String>,
    /// 拉过一轮没有（成功 / 失败都算）：失败后不再自动重试，否则每帧一个请求。
    pub asked: bool,
}

impl Refs {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 该不该现在去拉：没拉过、也不在飞。老引擎 404 之后 `asked` 也是 true —— 不自打自。
    pub(crate) fn should_load(&self) -> bool {
        !self.loading && !self.asked
    }

    pub(crate) fn begin(&mut self) {
        self.loading = true;
        self.error = None;
    }

    pub(crate) fn loaded(&mut self, roster: Vec<Combo>) {
        self.loading = false;
        self.asked = true;
        self.error = None;
        self.roster = Some(roster);
    }

    /// 拉失败（404 / 网络）：原文留着（层里贴出来 + 「重新拉一次」），名单清空 ——
    /// 不留上一份旧名单冒充这次的答案。
    pub(crate) fn failed(&mut self, message: String) {
        self.loading = false;
        self.asked = true;
        self.roster = None;
        self.error = Some(message);
    }

    /// 清单刷新时调用：下一次用到重新拉。
    pub(crate) fn clear(&mut self) {
        *self = Self::new();
    }

    /// 反向清单：`None` = 名单还没到（界面画「还没拉到」，不画「没人用」）。
    pub(crate) fn uses(&self, code: &str) -> Option<Vec<Use>> {
        self.roster.as_ref().map(|roster| reverse(roster, code))
    }

    /// 卡片脚下那个数：`None` = 名单还没到 —— 这时**不画**，不拿 0 充数。
    pub(crate) fn count(&self, code: &str) -> Option<usize> {
        self.uses(code).map(|uses| uses.len())
    }

    /// 层里贴出来的那句错误（带上「这是反向清单」的定语）。
    pub(crate) fn error_text(&self) -> Option<String> {
        self.error
            .as_ref()
            .map(|e| format!("拉不到组合名单（反向清单）：{e}"))
    }
}

/// 影响面那张表的三列（组合 / 传的参数 / 回滚后）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImpactRow {
    pub combo: String,
    pub params: String,
    /// 第三列的字：引擎给的 `reason`（有 `affected` 时）或组合自己的 `problem`。
    pub verdict: String,
    /// 要不要标黄底（引擎说它坏 / 会坏）。
    pub bad: bool,
}

/// 这份表的数据从哪来 —— 表头那枚标签写它。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImpactSource {
    /// 发布 / 回滚回包里的 `affected`（Nous#117 的判定本体）。
    EngineAffected,
    /// 反向清单（引擎 combos 回包）：确认屏**下手之前**能拿到的全部事实。
    ReverseList,
}

impl ImpactSource {
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::EngineAffected => ENGINE_TAG,
            Self::ReverseList => "引擎回包 · 反向清单",
        }
    }
}

/// 影响面：`affected` 有就用它（那是引擎对一个「变更前后」下的判定），没有就用反向清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Impact {
    pub rows: Vec<ImpactRow>,
    pub source: ImpactSource,
    /// 一行都没有时的那句人话（不是空白）。
    pub empty: Option<&'static str>,
    /// 表底下那句解释：数据是哪来的、Desk 有没有算东西。
    pub note: Option<&'static str>,
}

/// 影响面三列。
///
/// - `Some(affected)`：引擎**明确**说了这次变更会弄坏谁 —— 逐行原样摆，
///   `reason` 就是第三列（不翻译、不摘要）；空数组 → 「没人受影响」。
/// - `None`（字段缺席 / `affected: null`）：引擎没给判定 —— 这时退回**反向清单**，
///   第三列说这个组合**现在**的情况（`problem`），并注明「回滚后会怎样要看引擎回包」。
///   **确认屏下手之前拿不到 `affected`**（引擎在回滚动作里才算），所以那一屏走这条路。
pub(crate) fn impact(affected: Option<&[TriggerAffected]>, uses: &[Use]) -> Impact {
    match affected {
        Some(rows) => Impact {
            rows: rows
                .iter()
                .map(|a| ImpactRow {
                    combo: a.combo.clone(),
                    params: params_text(a.params.as_ref()),
                    verdict: if a.reason.trim().is_empty() {
                        "引擎没写原因".to_string()
                    } else {
                        a.reason.trim().to_string()
                    },
                    bad: true,
                })
                .collect(),
            source: ImpactSource::EngineAffected,
            empty: Some("没人受影响"),
            note: Some("判定是引擎算的：它拿新旧两份参数声明比过一遍，Desk 不算 diff。"),
        },
        None => Impact {
            rows: uses
                .iter()
                .map(|u| {
                    let state = u.state();
                    ImpactRow {
                        combo: u.name.clone(),
                        params: u.params_line(),
                        verdict: if u.problem.trim().is_empty() {
                            format!("{} · 回滚后要引擎回包才知道", state.label())
                        } else {
                            format!("{}：{}", state.label(), u.problem.trim())
                        },
                        bad: state.bad(),
                    }
                })
                .collect(),
            source: ImpactSource::ReverseList,
            empty: Some("没人受影响"),
            note: Some(
                "回滚之前引擎还没算过这次变更 —— 这里摆的是钉着它的组合现在的情况；\
                 回滚后会坏谁，引擎在回包 affected 里说。Desk 不算 diff。",
            ),
        },
    }
}

/// 发布前那次问话（`GET /v1/trigger-projects/{name}/preflight`）的回话。
///
/// 三态**不是**两态：
/// - [`Probe::Absent`] = 没问过 / 问失败 / 老内核没这个端点 → 那一节不画，照常发布；
/// - [`Probe::Unknown`] = 引擎回了 `affected: null`（组合根没装配）→ 写「引擎判不了」；
/// - [`Probe::Known`] = 引擎给了判定（`[]` = 明确没人受影响）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Probe {
    #[default]
    Absent,
    Unknown,
    Known(Vec<TriggerAffected>),
}

/// 发布那一节（谁受影响）要画什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Judgement {
    /// 没有任何引擎判定：整节不画（不拿空白 / 0 充数）。
    Skip,
    /// 引擎说它判不了：写一句实话，不画表。
    Unknown,
    /// 引擎给了判定（可能为空 = 没人受影响）。
    Known(Vec<TriggerAffected>),
}

/// 判定从哪来：**回执优先**（那一趟已经算过，比发布前问话更新），
/// 回执里没有 `affected`（老引擎 / 字段缺席）才看发布前问话。
pub(crate) fn publish_judgement(
    receipt: Option<&nous_engine::triggers::TriggerPublish>,
    probe: &Probe,
) -> Judgement {
    if let Some(rows) = receipt.and_then(|p| p.affected.as_deref()) {
        return Judgement::Known(rows.to_vec());
    }
    match probe {
        Probe::Absent => Judgement::Skip,
        Probe::Unknown => Judgement::Unknown,
        Probe::Known(rows) => Judgement::Known(rows.clone()),
    }
}

/// 回滚确认屏那一段：表，或「名单还没到」。
///
/// `uses == None` = combos 名单还没拉到（或拉失败）：那一屏要说「还没拿到清单」，
/// **不许** `unwrap_or_default()` 拿一份空表冒充「没人用」—— 那是两句相反的话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfirmImpact {
    NotLoaded,
    Table(Impact),
}

pub(crate) fn confirm_impact(uses: Option<&[Use]>) -> ConfirmImpact {
    match uses {
        Some(uses) => ConfirmImpact::Table(impact(None, uses)),
        None => ConfirmImpact::NotLoaded,
    }
}

fn params_text(value: Option<&serde_json::Value>) -> String {
    match value.filter(|v| !v.is_null()) {
        Some(serde_json::Value::Object(map)) if map.is_empty() => "没传参数".to_string(),
        Some(serde_json::Value::Object(map)) => crate::text_clip::clip(
            &map.iter()
                .map(|(k, v)| format!("{k}={}", scalar(v)))
                .collect::<Vec<_>>()
                .join(" · "),
            PARAMS_MAX,
        ),
        Some(other) => crate::text_clip::clip(&scalar(other), PARAMS_MAX),
        None => "没传参数".to_string(),
    }
}

/// JSON 标量 → 显示字：字符串去引号，其余照 `to_string`（`true` / `1.5` / `null`）。
fn scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combos(raw: serde_json::Value) -> Vec<Combo> {
        serde_json::from_value(raw).unwrap()
    }

    fn roster() -> Vec<Combo> {
        combos(serde_json::json!([
            { "name": "pr-triage", "trigger": "repo-watch",
              "params": { "mode": "single-shot", "repo": "nous/nous-app" },
              "session": null, "enabled": true, "problem": "" },
            { "name": "nightly-scan", "trigger": "repo-watch",
              "params": { "mode": "digest" }, "enabled": true,
              "problem": "模板 team-review-v2 不在了" },
            { "name": "off-but-pinned", "trigger": "repo-watch",
              "params": null, "enabled": false, "problem": "" },
            { "name": "someone-else", "trigger": "other-trigger", "params": {}, "enabled": true },
            { "name": "no-trigger", "params": {}, "enabled": true }
        ]))
    }

    fn item(raw: serde_json::Value) -> TriggerItem {
        serde_json::from_value(raw).unwrap()
    }

    /// 反向：只留钉着这个触发器的，顺序与引擎一致，关着的 / 坏了的照留。
    #[test]
    fn reverse_keeps_only_the_combos_pinned_to_this_trigger() {
        let got = reverse(&roster(), "repo-watch");
        assert_eq!(
            got.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
            vec!["pr-triage", "nightly-scan", "off-but-pinned"],
            "引擎顺序原样；关着的也是钉着它的"
        );
        assert_eq!(got[0].params.as_ref().unwrap()["mode"], "single-shot");
        assert_eq!(got[1].problem, "模板 team-review-v2 不在了", "引擎原文，不改写");
        assert!(reverse(&roster(), "repo-watch-2").is_empty(), "不许前缀命中");
        assert!(reverse(&roster(), "").is_empty(), "空 code 不匹配没钉触发器的组合");
    }

    /// 状态：`problem` 优先（跑不起来比关着更该先说），两格都是引擎给的。
    #[test]
    fn state_follows_engine_problem_before_enabled() {
        let got = reverse(&roster(), "repo-watch");
        assert_eq!(got[0].state(), State::Running);
        assert_eq!(got[1].state(), State::Broken);
        assert!(got[1].state().bad(), "坏了要黄底");
        assert_eq!(got[2].state(), State::Off);
        assert_eq!(State::Broken.label(), "跑不起来");
    }

    /// 参数那格：对象摊成 `k=v · k=v`；`null` / 空对象 → 「没传参数」；长的截断。
    #[test]
    fn params_line_renders_the_engine_json() {
        let got = reverse(&roster(), "repo-watch");
        assert_eq!(got[0].params_line(), "mode=single-shot · repo=nous/nous-app");
        assert_eq!(got[2].params_line(), "没传参数");
        assert!(!got[2].has_params(), "null 不算传了参数");
        assert!(got[0].has_params());

        let long = Use {
            name: "c".into(),
            params: Some(serde_json::json!({ "a": "x".repeat(200) })),
            session: None,
            enabled: true,
            problem: String::new(),
        };
        let line = long.params_line();
        assert!(line.chars().count() <= PARAMS_MAX, "{line}");
        assert!(line.ends_with('…'));
    }

    /// 概览那一行：三段按票面顺序拼，反向只在拉到过 combos 时出现。
    #[test]
    fn overview_names_the_count_the_template_and_the_fire_kinds() {
        let raw = item(serde_json::json!({
            "name": "repo-watch", "version": "v12", "summary": "盯仓",
            "templateRef": { "kind": "preset", "ref": "nightly" },
            "firesAllowedBy": ["system:cron", "human:joe", "system:event:github.push"]
        }));
        let uses = reverse(&roster(), "repo-watch");
        assert_eq!(
            overview(&raw, Some(&uses)),
            "被 3 个组合用 · 模板 preset / nightly · 点火 system/human"
        );
        // 还没拉 combos：不画「被 N 个组合用」（不能说 0）。
        assert_eq!(
            overview(&raw, None),
            "模板 preset / nightly · 点火 system/human"
        );
    }

    /// 老引擎（没有 `templateRef` / `firesAllowedBy` / 没有 combos）只出那句「没给」，
    /// 不许把「引擎没说」写成「没人用」。
    #[test]
    fn overview_degrades_instead_of_lying() {
        let bare = item(serde_json::json!({
            "name": "repo-watch", "version": "v12", "summary": "盯仓"
        }));
        assert_eq!(overview(&bare, None), NO_FORWARD);
        // 拉到过 combos 且确实没人钉：这句是引擎回包算出来的事实，照说。
        assert_eq!(overview(&bare, Some(&[])), EMPTY_USES);
        // 正向没给、反向有人钉：只说反向那半句，不编模板。
        let uses = reverse(&roster(), "repo-watch");
        assert_eq!(overview(&bare, Some(&uses)), "被 3 个组合用");
    }

    /// `firesAllowedBy` 是字符串数组：kind 去重保序，原文在 chip 里。
    #[test]
    fn fire_kinds_dedupe_in_engine_order() {
        let allowed = [
            "system:cron".to_string(),
            "system:cron".to_string(),
            "agent:claude".to_string(),
            "human:joe".to_string(),
            "mystery:x".to_string(),
        ];
        assert_eq!(fire_kinds(&allowed), vec!["system", "agent", "human", "mystery"]);
        assert!(fire_kinds(&[]).is_empty());

        let chips = actors(&allowed);
        assert_eq!(chips.len(), 5, "chip 不去重：名单是引擎的，5 个就是 5 个");
        assert_eq!(chips[0].raw, "system:cron");
        assert_eq!(chips[0].tone(), ActorTone::System);
        assert_eq!(chips[2].tone(), ActorTone::Agent);
        assert_eq!(chips[3].tone(), ActorTone::Human);
        assert_eq!(chips[4].tone(), ActorTone::Other, "认不出的 kind 走中性色");
    }

    /// 底脚计数：`M 个传了 params` 只数真有参数的（`null` / 空对象不算）。
    #[test]
    fn uses_hint_counts_the_ones_with_params() {
        let uses = reverse(&roster(), "repo-watch");
        assert_eq!(uses_hint(&uses), "共 3 个 · 2 个传了 params");
        assert_eq!(uses_hint(&[]), "共 0 个 · 0 个传了 params");
    }

    /// 状态机：拉过一轮（成功或失败）就不再自动重拉；清单刷新 `clear()` 后重新要。
    #[test]
    fn refs_fetch_once_and_refetch_after_a_list_refresh() {
        let mut refs = Refs::new();
        assert!(refs.should_load(), "一开始没拉过");
        refs.begin();
        assert!(!refs.should_load(), "飞着的时候不发第二个");
        refs.loaded(roster());
        assert!(!refs.should_load(), "拿到了就不自动重拉");
        assert_eq!(refs.count("repo-watch"), Some(3));
        assert_eq!(refs.count("nobody"), Some(0));

        refs.clear();
        assert!(refs.should_load(), "清单刷新之后重新拉");
        assert_eq!(refs.count("repo-watch"), None, "还没拉到：不画 0");
    }

    /// 拉失败：名单清空（不拿旧名单冒充）、有「重新拉一次」的余地，但不自动重试。
    #[test]
    fn refs_failure_keeps_the_engine_words_and_stops_the_retry_storm() {
        let mut refs = Refs::new();
        refs.begin();
        refs.loaded(roster());
        refs.begin();
        refs.failed("引擎 404：没有 /v1/combos".into());
        assert!(refs.roster.is_none(), "旧名单不许留着冒充这次的答案");
        assert_eq!(refs.uses("repo-watch"), None);
        assert!(!refs.should_load(), "失败不自动重试");
        let text = refs.error_text().unwrap();
        assert!(text.contains("引擎 404"), "引擎原文照贴：{text}");
    }

    fn affected(raw: serde_json::Value) -> Vec<TriggerAffected> {
        serde_json::from_value(raw).unwrap()
    }

    /// 引擎给了 `affected`：逐行摆引擎的原因，标签写「引擎回包」。
    #[test]
    fn impact_prefers_the_engine_affected_rows() {
        let rows = affected(serde_json::json!([
            { "combo": "team-review", "params": { "mode": "digest" }, "reason": "参数「flag」新版没有了" },
            { "combo": "nightly-archive", "params": null, "reason": "删掉的参数 epoch 还在用" }
        ]));
        let got = impact(Some(&rows), &[]);
        assert_eq!(got.source, ImpactSource::EngineAffected);
        assert_eq!(got.source.tag(), "引擎回包");
        assert_eq!(got.rows.len(), 2);
        assert_eq!(got.rows[0].combo, "team-review");
        assert_eq!(got.rows[0].params, "mode=digest");
        assert_eq!(got.rows[0].verdict, "参数「flag」新版没有了");
        assert!(got.rows[0].bad);
        assert_eq!(got.rows[1].params, "没传参数");

        // 引擎明确说没人受影响 → 一行 + 一句人话，不是空白。
        let empty = impact(Some(&[]), &[]);
        assert!(empty.rows.is_empty());
        assert_eq!(empty.empty, Some("没人受影响"));
    }

    /// 没有 `affected`（确认屏下手之前就是这样）：退回反向清单，第三列说组合**现在**的情况。
    #[test]
    fn impact_falls_back_to_the_reverse_list_before_the_engine_has_judged() {
        let uses = reverse(&roster(), "repo-watch");
        let got = impact(None, &uses);
        assert_eq!(got.source, ImpactSource::ReverseList);
        assert!(got.source.tag().contains("反向清单"));
        assert_eq!(got.rows.len(), 3);
        assert_eq!(got.rows[0].combo, "pr-triage");
        assert_eq!(got.rows[0].params, "mode=single-shot · repo=nous/nous-app");
        assert!(!got.rows[0].bad, "现在能跑的组合不标黄");
        assert_eq!(got.rows[1].verdict, "跑不起来：模板 team-review-v2 不在了");
        assert!(got.rows[1].bad);
        // 没传参数的也占一行（「回滚后」那格才是要看的）。
        assert_eq!(got.rows[2].params, "没传参数");
        assert!(got.note.unwrap().contains("Desk 不算 diff"));

        // 没人钉着它 → 同样一句「没人受影响」，不是空白表。
        let empty = impact(None, &[]);
        assert!(empty.rows.is_empty());
        assert_eq!(empty.empty, Some("没人受影响"));
    }

    /// 确认屏那一段：名单没到就说「没到」，不拿一份空表冒充「没人用」。
    #[test]
    fn confirm_impact_does_not_turn_a_missing_roster_into_nobody_uses_it() {
        assert_eq!(confirm_impact(None), ConfirmImpact::NotLoaded);

        // 名单到了、确实没人钉着：这时「没人受影响」是真的。
        let got = confirm_impact(Some(&[]));
        match got {
            ConfirmImpact::Table(t) => {
                assert!(t.rows.is_empty());
                assert_eq!(t.empty, Some("没人受影响"));
            }
            ConfirmImpact::NotLoaded => panic!("名单到了就该画表"),
        }

        let uses = reverse(&roster(), "repo-watch");
        match confirm_impact(Some(&uses)) {
            ConfirmImpact::Table(t) => assert_eq!(t.rows.len(), 3),
            ConfirmImpact::NotLoaded => panic!("名单到了就该画表"),
        }
    }

    /// 发布那一节的判定：回执优先，其次发布前问话；两样都没有 → 整节不画。
    /// `affected: null` 是「引擎判不了」，不是「没人坏」。
    #[test]
    fn publish_judgement_prefers_the_receipt_and_keeps_null_apart_from_empty() {
        let raw_rows = serde_json::json!([
            { "combo": "team-review", "params": { "mode": "digest" }, "reason": "参数没了" }
        ]);
        let rows = affected(raw_rows.clone());
        let receipt: nous_engine::triggers::TriggerPublish = serde_json::from_value(serde_json::json!({
            "committed": true, "pushed": true, "affected": raw_rows
        }))
        .unwrap();

        // 回执有判定：盖过问话（哪怕问话是「没人」）。
        assert_eq!(
            publish_judgement(Some(&receipt), &Probe::Known(vec![])),
            Judgement::Known(rows.clone())
        );

        // 回执没给（老引擎）→ 看问话。
        let old: nous_engine::triggers::TriggerPublish =
            serde_json::from_value(serde_json::json!({ "committed": true, "pushed": true })).unwrap();
        assert_eq!(
            publish_judgement(Some(&old), &Probe::Known(rows.clone())),
            Judgement::Known(rows.clone())
        );
        assert_eq!(publish_judgement(Some(&old), &Probe::Unknown), Judgement::Unknown);
        assert_eq!(publish_judgement(Some(&old), &Probe::Absent), Judgement::Skip);

        // 回执里明确 `[]`（没人受影响）也不能被问话顶掉。
        let none: nous_engine::triggers::TriggerPublish =
            serde_json::from_value(serde_json::json!({ "committed": true, "affected": [] })).unwrap();
        assert_eq!(
            publish_judgement(Some(&none), &Probe::Known(rows.clone())),
            Judgement::Known(vec![])
        );
    }
}
