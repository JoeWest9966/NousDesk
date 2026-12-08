//! Desk-A7（#86）：压缩的**外观层** —— 方案 20 底部圆角卡 + 自动压缩设置浮层 +
//! 摘要 entry 卡。
//!
//! 权威参照：`demo/desk-a7-compaction/preview-interactive.html`（方案 20，交互版）。
//! 这一层只做「把 [`CompactionView`] 和会话设置画成人话」，不判状态、不算阈值：
//!
//! - 三触发器 / 失败 / 收尾的语义在 `compaction_state.rs`（引擎说了算）；
//! - 「该不该压」在引擎（票面判据 10：Desk 不自行计算当前上下文）；
//! - 手动入口在 `commands.rs`（`/compact`），能不能按由 `capability.rs` 一处判。
//!
//! ## 和 demo 的偏差（都不造假，逐条有理由）
//!
//! 1. **不画「用量条 / 还差 Xk」**：契约里没有「当前上下文用了多少 token」这个数
//!    （`live.compactions` 只有 trigger/taskId/attempt/blocking/retry；`pi.usage`
//!    是累计账本，不是上下文占用）。自己按 entry 估算 = 客户端算状态（判据 10 禁止）。
//!    摘要的 usage 归 Desk-A8（判据 12），这里也不显示 `before → after`。
//! 2. **不画「摘要中 62%」**：引擎没有进度百分比（`tasks[].state.checkpoint.phase`
//!    只说阶段）。卡上写「摘要中」，不编数字。
//! 3. **没有「轮数阈值」**：`CompactionSettings` 只有 token 三类阈值（reserve /
//!    keepRecent / background），轮数模式没有端点也不进契约。
//! 4. **配置浮层只做会话级**：全局设置没有端点（`wire.md`），浮层底部那行照 demo
//!    写「全局设置无端点 · 只改会话值」，不假装能存。
//! 5. **「最近记录」只列真实知道的**：进行中 / 最近失败 / 最近摘要与它的 boundary。
//!    demo 里那份历史列表是演示数据（引擎不给压缩历史查询），不造。

fn t() -> crate::theme::Skin { crate::theme::cur() }

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::compaction_state::CompactionView;
use nous_engine::types::CompactionSettings;

// ── 卡的口径 ────────────────────────────────────────────────────────────

/// demo 的 `data-tone`：五种底色。tone 只由观察到的状态决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// 没在跑、没失败、没见过摘要：待触发。
    Idle,
    /// 逼近触发点 / 阻塞阈值压缩（有一次生成在等它）。
    Warn,
    /// 压缩在跑（不阻塞）。
    Run,
    /// 上一次失败还挂着（保留到成功摘要）。
    Fail,
    /// 最近一次压缩成功了。
    Ok,
}

/// 一次压缩在跑时用它自己的触发器；多条在飞时取**第一条**（快照顺序是引擎排的，
/// 不重排）。阻塞比不阻塞更值得被看见，所以一旦有 blocking 就升到 [`Tone::Warn`]。
pub fn tone(view: &CompactionView) -> Tone {
    if !view.runs.is_empty() {
        return if view.blocking_run().is_some() {
            Tone::Warn
        } else {
            Tone::Run
        };
    }
    if view.failure.is_some() {
        return Tone::Fail;
    }
    if view.last_summary_entry.is_some() {
        return Tone::Ok;
    }
    Tone::Idle
}

/// 自动压缩开着没有。没配过（`None`）= 引擎默认，按开着算 —— 卡上只回答
/// 「引擎会不会自己压」，不替用户假设一个他没设过的值。
pub fn auto_on(settings: &Option<CompactionSettings>) -> bool {
    settings.as_ref().and_then(|s| s.enabled).unwrap_or(true)
}

/// `150000` → `150k`；非整千带一位小数。跟 demo 的 `fmtK` 同口径。
pub fn k(tokens: i64) -> String {
    let v = tokens as f64 / 1000.;
    if (v.fract() * 10.).round() == 0. {
        format!("{}k", v as i64)
    } else {
        format!("{v:.1}k")
    }
}

/// 卡上三段字：标题 / 副行 / 右格 / 备注。纯数据，单测钉住。
#[derive(Debug, Clone, PartialEq)]
pub struct Lines {
    pub icon: &'static str,
    pub title: String,
    pub sub: String,
    pub right: String,
    pub note: String,
    /// 用量条 + 「还差多少」（`live.contextUsage`）。`None` = 引擎没给窗口 → 整条不画。
    pub usage: Option<UsageLine>,
}

/// 卡上那条用量（demo 方案 20 的 `.ub` + `.num`）。
///
/// **数全来自引擎**（`pi.live.contextUsage`）：Desk 不按 entry 的 `usage` 自己估 ——
/// 那会变成第二套算法，条上的进度和引擎的阈值判定立刻分家（判据 10）。
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLine {
    /// `96.4k / 183.6k`（已用 / 阻塞阈值）。
    pub text: String,
    /// 已用 / 阈值，夹到 `0..=1`（画条用）。
    pub ratio: f32,
    /// 已到 / 过了触发点（条用 danger 色）。
    pub past: bool,
    /// `还差 87.2k` / `已到点 · 还超 1.2k`。
    pub note: String,
}

/// 把引擎的 `live.contextUsage` 折成卡上那三样。
///
/// 窗口 <= 0 或整项缺席 → `None`：没有分母就不画条、不写百分比（跟引擎「窗口未知时
/// 不写 contextUsage」是同一条规矩的两端）。
pub fn usage_line(usage: Option<&nous_engine::ContextUsage>) -> Option<UsageLine> {
    let usage = usage?;
    if usage.window_tokens <= 0 {
        return None;
    }
    let note = if usage.past_threshold() {
        format!(
            "已到点 · 还超 {}",
            k((usage.used_tokens - usage.threshold_tokens).max(0))
        )
    } else {
        format!("还差 {}", k(usage.remaining_tokens.max(0)))
    };
    Some(UsageLine {
        text: format!(
            "{} / {}",
            k(usage.used_tokens),
            k(usage.threshold_tokens)
        ),
        ratio: usage.ratio(),
        past: usage.past_threshold(),
        note,
    })
}

/// 卡怎么说话。只读观察到的状态 + 用户设过的值，不看能力声明
/// （「引擎没声明自动触发」这句话归设置浮层说 —— 卡上少一句就少一层噪音）。
pub fn lines(view: &CompactionView, settings: &Option<CompactionSettings>) -> Lines {
    let auto = auto_on(settings);
    let usage = usage_line(view.usage.as_ref());
    if let Some(run) = view.runs.first() {
        let retry = run.retry.as_ref();
        let note = if let Some(at) = retry.and_then(|r| r.at) {
            format!("退避到 {} 再试", clock(at))
        } else if retry.and_then(|r| r.error.clone()).is_some() {
            "退避中".to_string()
        } else {
            "摘要中".to_string()
        };
        let sub = match (run.task_id, run.attempt) {
            (Some(task), Some(attempt)) => {
                format!("task {task} · attempt {attempt}{}", if run.blocking { " · blocking" } else { "" })
            }
            (Some(task), None) => format!("task {task}{}", if run.blocking { " · blocking" } else { "" }),
            _ => {
                if run.blocking {
                    "blocking".to_string()
                } else {
                    String::new()
                }
            }
        };
        return Lines {
            icon: if run.blocking { "‖" } else { "⟳" },
            title: format!("{}压缩", run.trigger.label()),
            sub,
            right: run.task_id.map(|id| format!("#{id}")).unwrap_or_default(),
            note,
            usage,
        };
    }
    if let Some(failure) = &view.failure {
        return Lines {
            icon: "✕",
            title: "压缩失败".to_string(),
            sub: failure
                .error
                .clone()
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| "引擎没给原因".to_string()),
            right: format!("{} · #{}", failure.trigger.label(), failure.task_id.unwrap_or(0)),
            note: if auto {
                "保留到下一次成功摘要".to_string()
            } else {
                "保留到下一次成功摘要 · 自动已关".to_string()
            },
            usage,
        };
    }
    if let Some(summary) = view.last_summary_entry {
        let head = view
            .boundary
            .as_ref()
            .and_then(|b| b.boundary.as_ref())
            .and_then(|b| as_i64(&b.head));
        return Lines {
            icon: "✓",
            title: "上下文已压缩".to_string(),
            sub: match head {
                Some(head) => format!("摘要 #{summary} · firstKept {head}"),
                None => format!("摘要 #{summary}"),
            },
            right: format!("#{summary}"),
            note: "上下文事件，不是回答".to_string(),
            usage,
        };
    }
    // 待触发：副行只写**用户设过的值**（没设过就说「引擎默认」，不编数字）。
    // 备注优先写「还差多少」—— 引擎给了窗口就有这一句，没给就退回原来那句。
    let sub = knobs_summary(settings);
    let note = if !auto {
        "自动已关 · /compact 手动".to_string()
    } else {
        usage
            .as_ref()
            .map(|usage| usage.note.clone())
            .unwrap_or_else(|| "引擎判定，Desk 只观察".to_string())
    };
    Lines {
        icon: if auto { "⟳" } else { "—" },
        title: if auto {
            "自动压缩".to_string()
        } else {
            "压缩（自动关）".to_string()
        },
        sub,
        right: String::new(),
        note,
        usage,
    }
}

/// 待触发时那句「设了什么」：只列**设过的**字段，没设过就说「引擎默认」。
pub fn knobs_summary(settings: &Option<CompactionSettings>) -> String {
    let Some(s) = settings else {
        return "引擎默认".to_string();
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(v) = s.reserve_tokens {
        parts.push(format!("预留 {}", k(v)));
    }
    if let Some(v) = s.keep_recent_tokens {
        parts.push(format!("保留最近 {}", k(v)));
    }
    if let Some(v) = s.background_tokens {
        parts.push(if v == 0 {
            "后台关".to_string()
        } else {
            format!("后台 {}", k(v))
        });
    }
    if parts.is_empty() {
        "引擎默认".to_string()
    } else {
        parts.join(" · ")
    }
}

fn as_i64(value: &serde_json::Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

/// epoch ms → `HH:MM`（本地时区，跟日志/列表同一套取法）。
fn clock(epoch_ms: i64) -> String {
    crate::history::clock_hm(epoch_ms)
}

// ── 设置浮层：编辑口径（纯逻辑，单测钉住） ─────────────────────────────

/// 三个能调的阈值。`enabled` 单独走 [`set_enabled`] —— 它是开关，不是数字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knob {
    Reserve,
    KeepRecent,
    Background,
}

/// 步进量。**不是引擎默认值**，只是「按一下动多少」。
pub const RESERVE_STEP: i64 = 4_000;
pub const KEEP_STEP: i64 = 4_000;
pub const BACKGROUND_STEP: i64 = 8_000;

/// 没设过时按一下从哪儿起（不是引擎默认，是步进起点）。
pub const RESERVE_BASE: i64 = 20_000;
pub const KEEP_BASE: i64 = 16_000;
pub const BACKGROUND_BASE: i64 = 16_000;

impl Knob {
    pub fn label(self) -> &'static str {
        match self {
            Self::Reserve => "触发点",
            Self::KeepRecent => "保留最近",
            Self::Background => "后台压缩",
        }
    }

    pub fn unit(self) -> &'static str {
        "tokens"
    }

    pub fn step(self) -> i64 {
        match self {
            Self::Reserve => RESERVE_STEP,
            Self::KeepRecent => KEEP_STEP,
            Self::Background => BACKGROUND_STEP,
        }
    }

    pub fn base(self) -> i64 {
        match self {
            Self::Reserve => RESERVE_BASE,
            Self::KeepRecent => KEEP_BASE,
            Self::Background => BACKGROUND_BASE,
        }
    }

    /// 预置档（demo 的 presets；后台那颗 `0` = 关闭）。
    pub fn presets(self) -> &'static [i64] {
        match self {
            Self::Reserve => &[110_000, 150_000, 180_000],
            Self::KeepRecent => &[8_000, 16_000, 32_000],
            Self::Background => &[0, 16_000, 32_000],
        }
    }

    pub fn get(self, settings: &Option<CompactionSettings>) -> Option<i64> {
        let s = settings.as_ref()?;
        match self {
            Self::Reserve => s.reserve_tokens,
            Self::KeepRecent => s.keep_recent_tokens,
            Self::Background => s.background_tokens,
        }
    }

    fn put(self, s: &mut CompactionSettings, value: Option<i64>) {
        match self {
            Self::Reserve => s.reserve_tokens = value,
            Self::KeepRecent => s.keep_recent_tokens = value,
            Self::Background => s.background_tokens = value,
        }
    }
}

/// 按一下 −/+：从**当前已知值**（没有就用步进起点）加减，夹到非负。
///
/// 返回值要**整份**发回去 —— 引擎是整值替换（`wire.md`：只发一部分会把没发的
/// 键整块清掉），所以这里从缓存整份克隆再改一个字段。
pub fn step(settings: &Option<CompactionSettings>, knob: Knob, delta: i64) -> CompactionSettings {
    let mut next = settings.clone().unwrap_or_default();
    let base = knob.get(settings).unwrap_or_else(|| knob.base());
    knob.put(&mut next, Some((base + delta).max(0)));
    next
}

/// 直接设一个值（预置档）；`None` = 清掉这一项、回到引擎默认。
pub fn set(settings: &Option<CompactionSettings>, knob: Knob, value: Option<i64>) -> CompactionSettings {
    let mut next = settings.clone().unwrap_or_default();
    knob.put(&mut next, value);
    next
}

/// 某一档阈值的**引擎生效值**（`live.contextUsage` 带出来的那份）。
///
/// 只用来把「没设过」的那一栏写成「引擎 20k」而不是「引擎默认」：引擎既然已经给了
/// 生效值，就不该让用户以为「默认」是个没读到的猜数。整项缺席 = `None`（不编）。
pub fn effective(
    knob: Knob,
    usage: Option<&nous_engine::ContextUsage>,
) -> Option<i64> {
    let usage = usage?;
    match knob {
        Knob::Reserve => Some(usage.reserve_tokens),
        Knob::KeepRecent => Some(usage.keep_recent_tokens),
        Knob::Background => Some(usage.background_tokens),
    }
}

/// 自动压缩开关：`Some(true/false)` 写死，`None` = 清掉、跟引擎默认。
pub fn set_enabled(settings: &Option<CompactionSettings>, value: Option<bool>) -> CompactionSettings {
    let mut next = settings.clone().unwrap_or_default();
    next.enabled = value;
    next
}

/// 浮层里「最近记录」的几行（只列真知道的三种）。
pub fn recent(view: &CompactionView) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for run in &view.runs {
        out.push((
            format!("运行中 · {}", run.trigger.label()),
            match (run.task_id, run.attempt) {
                (Some(task), Some(attempt)) => format!("task {task} · attempt {attempt}"),
                (Some(task), None) => format!("task {task}"),
                _ => "—".to_string(),
            },
        ));
    }
    if let Some(failure) = &view.failure {
        out.push((
            format!("失败保留 · {}", failure.trigger.label()),
            failure.error.clone().unwrap_or_else(|| "引擎没给原因".into()),
        ));
    }
    if let Some(summary) = view.last_summary_entry {
        let head = view
            .boundary
            .as_ref()
            .and_then(|b| b.boundary.as_ref())
            .and_then(|b| as_i64(&b.head));
        out.push((
            format!("最近摘要 · #{summary}"),
            match head {
                Some(head) => format!("第 {head} 条起原样保留"),
                None => "—".to_string(),
            },
        ));
    }
    if let Some(start) = view.boundary.as_ref().and_then(|b| b.start_entry_id) {
        out.push(("上下文起点".to_string(), format!("#{start}")));
    }
    // 落地过的压缩：只列**真 entry**（引擎没有压缩历史查询，摘要 entry 自带 reason /
    // timestamp / head，这三样就是一条历史）。最新那条已经由上面「最近摘要」那一行代表，
    // 这里从第二条起，别念两遍。
    for record in view.history.iter().filter(|record| {
        view.last_summary_entry != Some(record.entry_id)
    }) {
        out.push((
            format!("摘要 #{} · {}", record.entry_id, record.trigger.label()),
            match (record.at, record.first_kept) {
                (Some(at), Some(head)) => {
                    format!("{} · 第 {head} 条起原样保留", clock(at))
                }
                (Some(at), None) => clock(at),
                (None, Some(head)) => format!("第 {head} 条起原样保留"),
                (None, None) => "—".to_string(),
            },
        ));
    }
    out
}

/// `/compact status` 那一行（只读回执；不往聊天里塞假消息）。
pub fn status_line(view: &CompactionView, settings: &Option<CompactionSettings>) -> String {
    let auto = match settings.as_ref().and_then(|s| s.enabled) {
        Some(true) => "开",
        Some(false) => "关",
        None => "引擎默认",
    };
    let run = match view.runs.first() {
        Some(run) => format!(
            "{} #{}{}{}",
            run.trigger.label(),
            run.task_id.unwrap_or(0),
            run.attempt.map(|a| format!(" attempt {a}")).unwrap_or_default(),
            if run.blocking { " blocking" } else { "" }
        ),
        None => "无".to_string(),
    };
    let fail = match &view.failure {
        Some(f) => format!("{}：{}", f.trigger.label(), f.error.clone().unwrap_or_default()),
        None => "无".to_string(),
    };
    let last = match view.last_summary_entry {
        Some(id) => format!("#{id}"),
        None => "无".to_string(),
    };
    // 没设过任何阈值时别把「引擎默认」重复念两遍（自动那一格已经说了）。
    let knobs = knobs_summary(settings);
    let knobs = if knobs == "引擎默认" {
        String::new()
    } else {
        format!(" · {knobs}")
    };
    format!("压缩 · 自动 {auto}{knobs} · 运行 {run} · 失败 {fail} · 最近摘要 {last}")
}

// ── 卡的渲染 ────────────────────────────────────────────────────────────

fn tone_bg(tone: Tone) -> u32 {
    match tone {
        Tone::Idle | Tone::Ok => t().p.panel,
        Tone::Warn => t().p.warn_soft,
        Tone::Run => t().p.accent_soft,
        Tone::Fail => t().p.danger_soft,
    }
}

fn tone_border(tone: Tone) -> u32 {
    match tone {
        Tone::Idle => t().p.line_soft,
        Tone::Ok => t().p.accent_soft,
        Tone::Warn => t().p.warn,
        Tone::Run => t().p.accent_soft_hover,
        Tone::Fail => t().p.danger_soft,
    }
}

fn tone_fg(tone: Tone) -> u32 {
    match tone {
        Tone::Idle | Tone::Ok => t().p.text,
        Tone::Warn => t().p.warn,
        Tone::Run => t().p.accent_fg,
        Tone::Fail => t().p.danger_fg,
    }
}

/// 点一下卡的回调。
pub type Opener = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// 方案 20 那张卡：与输入卡同宽、同左沿，叠在它上面（7px 缝）。
///
/// `open` 只影响「配置」那格的选中态（浮层开没开），不影响卡本身的读法。
pub fn card(
    view: &CompactionView,
    settings: &Option<CompactionSettings>,
    open: bool,
    on_open: Opener,
) -> AnyElement {
    let tone = tone(view);
    let l = lines(view, settings);
    let typeset = |px: f32| t().fs(px);
    div()
        .id(ElementId::Name("compaction-card".into()))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .w_full()
        .h(t().d(34.))
        .px(t().d(9.))
        .rounded(t().r(8.))
        .border(t().d(1.))
        .border_color(rgb(tone_border(tone)))
        .bg(rgb(tone_bg(tone)))
        .overflow_hidden()
        .cursor_pointer()
        .hover(|s| s.border_color(rgb(t().p.line_strong)))
        .on_click(move |event, window, cx| on_open(event, window, cx))
        .child(
            div()
                .flex_none()
                .w(t().d(14.))
                .text_size(typeset(11.))
                .text_color(rgb(tone_fg(tone)))
                .child(l.icon),
        )
        .child(
            div()
                .flex_none()
                .text_size(typeset(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(tone_fg(tone)))
                .child(l.title),
        )
        .when(!l.sub.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .max_w(t().d(340.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(typeset(9.5))
                    .font_family("Consolas")
                    .text_color(rgb(if matches!(tone, Tone::Idle | Tone::Ok) {
                        t().p.muted
                    } else {
                        tone_fg(tone)
                    }))
                    .child(l.sub),
            )
        })
        // 用量条（demo 方案 20 的 `.ub`）：已用 / 阻塞阈值，条宽按引擎给的数夹到 0..1。
        .when_some(l.usage.clone(), |el, usage| {
            let fill = (78. * usage.ratio).max(2.);
            let bar_color = if usage.past {
                t().p.danger_fg
            } else if matches!(tone, Tone::Warn) {
                t().p.warn
            } else {
                t().p.accent
            };
            el.child(
                div()
                    .flex_none()
                    .w(t().d(78.))
                    .h(t().d(3.))
                    .rounded(t().r(999.))
                    .bg(rgb(t().p.line_soft))
                    .overflow_hidden()
                    .child(div().w(t().d(fill)).h_full().bg(rgb(bar_color))),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(typeset(9.))
                    .font_family("Consolas")
                    .text_color(rgb(if usage.past {
                        t().p.danger_fg
                    } else {
                        t().p.muted
                    }))
                    .child(usage.text),
            )
        })
        .child(div().flex_1())
        .when(!l.note.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(typeset(9.5))
                    .text_color(rgb(t().p.muted))
                    .child(l.note),
            )
        })
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(t().d(4.))
                .px(t().d(7.))
                .py(t().d(1.))
                .rounded(t().r(999.))
                .border(t().d(1.))
                .border_color(rgb(if open { t().p.line_strong } else { t().p.line }))
                .bg(rgb(t().p.surface))
                .child(
                    Icon::new(IconName::Settings)
                        .size(t().d(10.))
                        .text_color(rgb(if open { t().p.accent_fg } else { t().p.muted })),
                )
                .child(
                    div()
                        .text_size(typeset(9.5))
                        .text_color(rgb(if open { t().p.accent_fg } else { t().p.muted }))
                        .child("配置"),
                ),
        )
        .into_any_element()
}

// ── 设置浮层的渲染 ──────────────────────────────────────────────────────

/// 关掉浮层。
pub type OnClose = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
/// 三态开关（`None` = 跟引擎默认）。
pub type OnEnabled = Rc<dyn Fn(Option<bool>, &mut Window, &mut App) + 'static>;
/// 阈值 −/+（`delta` 只有正负步进）。
pub type OnStep = Rc<dyn Fn(Knob, i64, &mut Window, &mut App) + 'static>;
/// 阈值直接设 / 清除（`None` = 交回引擎默认）。
pub type OnSet = Rc<dyn Fn(Knob, Option<i64>, &mut Window, &mut App) + 'static>;

/// 浮层里的点击回调。全由 `app.rs` 造（这里不知道 `engine` / `session`）。
pub struct Hooks {
    pub on_close: OnClose,
    pub on_enabled: OnEnabled,
    pub on_step: OnStep,
    pub on_set: OnSet,
}

/// 自动压缩设置浮层（demo 的 `.cfgpop`）。`gated` = 配置能力灰着的理由。
#[allow(clippy::too_many_arguments)]
pub fn popover(
    view: &CompactionView,
    settings: &Option<CompactionSettings>,
    gated: Option<&str>,
    // 引擎有没有声明 `features.compaction.auto`：没声明就说清「开关能写，但引擎
    // 不会自己触发」（不把「没声明」说成「已关」）。
    auto_declared: bool,
    busy: bool,
    error: Option<&str>,
    session: Option<i64>,
    width: f32,
    max_h: f32,
    hooks: Hooks,
) -> AnyElement {
    let dim = gated.is_some() || busy;
    let mut body: Vec<AnyElement> = Vec::new();

    // ① 自动压缩：三态（跟随引擎 / 开 / 关）。
    let enabled = settings.as_ref().and_then(|s| s.enabled);
    let seg = |label: &str, value: Option<bool>, current: Option<bool>| -> AnyElement {
        let on = value == current;
        let cb = Rc::clone(&hooks.on_enabled);
        div()
            .id(ElementId::Name(
                format!("cmp-enabled-{}", label).into(),
            ))
            .px(t().d(9.))
            .py(t().d(3.))
            .text_size(t().fs(10.5))
            .text_color(rgb(if on { t().p.panel } else { t().p.text_2 }))
            .bg(rgb(if on { t().p.text } else { t().p.panel }))
            .when(!on, |el| el.hover(|s| s.bg(rgb(t().p.hover))))
            .when(!dim, |el| el.cursor_pointer())
            .on_click(move |_event: &ClickEvent, window, cx| {
                if !dim {
                    cb(value, window, cx)
                }
            })
            .child(label.to_string())
            .into_any_element()
    };
    let enabled_seg = div()
        .flex()
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_strong))
        .overflow_hidden()
        .children([
            seg("跟随引擎", None, enabled),
            seg("开", Some(true), enabled),
            seg("关", Some(false), enabled),
        ]);
    body.push(
        cfg_row(
            "自动压缩",
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(enabled_seg)
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.faint))
                        .child(if auto_declared {
                            "到点由引擎自己压；失败保留到下一次成功摘要"
                        } else {
                            "引擎未声明自动触发（features.compaction.auto = false）：开关能写，但不会自己压"
                        }),
                )
                .into_any_element(),
        ),
    );

    // ①b 引擎算好的占用与阈值（`live.contextUsage`）：一行读数，不画条（条在卡上）。
    // 没这一项 = 引擎没给窗口（编目没写 contextWindow / 这一轮还没起过），直说。
    body.push(
        div()
            .flex()
            .flex_col()
            .gap(t().d(2.))
            .pt(t().d(6.))
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .text_size(t().fs(9.))
                    .text_color(rgb(t().p.faint))
                    .child("当前占用")
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .child(if auto_declared {
                                "引擎算的（与阈值判定同一个口径）"
                            } else {
                                "引擎算的；自动触发未声明"
                            }),
                    ),
            )
            .child(match view.usage.as_ref() {
                Some(usage) if usage.window_tokens > 0 => div()
                    .text_size(t().fs(9.5))
                    .font_family("Consolas")
                    .text_color(rgb(if usage.past_threshold() {
                        t().p.danger_fg
                    } else {
                        t().p.text_2
                    }))
                    .child(format!(
                        "{} / {} · 触发点 {} · {}",
                        k(usage.used_tokens),
                        k(usage.window_tokens),
                        k(usage.threshold_tokens),
                        usage_line(Some(usage))
                            .map(|line| line.note)
                            .unwrap_or_default()
                    )),
                _ => div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.faint))
                    .child("引擎还没给窗口（编目没写 contextWindow，或这一轮还没起过）——没有分母就不画进度"),
            })
            .into_any_element(),
    );

    // ② 三个阈值：−/+ 与预置档。
    for knob in [Knob::Reserve, Knob::KeepRecent, Knob::Background] {
        let value = knob.get(settings);
        let shown = match value {
            Some(0) if knob == Knob::Background => "关".to_string(),
            Some(v) => k(v),
            // 没设过：引擎给了生效值就写它（`live.contextUsage` 是唯一的读面），
            // 没给才退回「引擎默认」——不把「没读到」说成「真的是默认」。
            None => match effective(knob, view.usage.as_ref()) {
                Some(v) if knob == Knob::Background && v == 0 => "引擎 关".to_string(),
                Some(v) => format!("引擎 {}", k(v)),
                None => "引擎默认".to_string(),
            },
        };
        let minus = Rc::clone(&hooks.on_step);
        let plus = Rc::clone(&hooks.on_step);
        let (step, dim_row) = (knob.step(), dim);
        let stepper = div()
            .flex()
            .items_center()
            .gap(t().d(4.))
            .child(step_button("−", dim_row, move |window, cx| {
                minus(knob, -step, window, cx)
            }))
            .child(
                div()
                    .w(t().d(72.))
                    .text_size(t().fs(10.))
                    .font_family("Consolas")
                    .text_color(rgb(t().p.text_2))
                    .child(shown),
            )
            .child(step_button("+", dim_row, move |window, cx| {
                plus(knob, step, window, cx)
            }));
        let mut presets: Vec<AnyElement> = knob
            .presets()
            .iter()
            .map(|value| {
                let cb = Rc::clone(&hooks.on_set);
                let value = *value;
                let label = if knob == Knob::Background && value == 0 {
                    "关".to_string()
                } else {
                    k(value)
                };
                div()
                    .id(ElementId::Name(
                        format!("cmp-preset-{}-{value}", knob.label()).into(),
                    ))
                    .px(t().d(6.))
                    .py(t().d(1.))
                    .rounded(t().r(4.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .text_size(t().fs(9.))
                    .font_family("Consolas")
                    .text_color(rgb(t().p.muted))
                    .when(!dim_row, |el| el.cursor_pointer().hover(|s| s.border_color(rgb(t().p.line_strong))))
                    .on_click(move |_event: &ClickEvent, window, cx| {
                        if !dim_row {
                            cb(knob, Some(value), window, cx)
                        }
                    })
                    .child(label)
                    .into_any_element()
            })
            .collect();
        // 「清除」：把这一项交回引擎默认（整值里这一键缺席）。
        let clear = Rc::clone(&hooks.on_set);
        presets.push(
            div()
                .id(ElementId::Name(
                    format!("cmp-clear-{}", knob.label()).into(),
                ))
                .px(t().d(6.))
                .py(t().d(1.))
                .text_size(t().fs(9.))
                .text_color(rgb(t().p.faint))
                .when(value.is_some(), |el| el.cursor_pointer())
                .when(value.is_none(), |el| el.opacity(0.45))
                .on_click(move |_event: &ClickEvent, window, cx| {
                    if !dim_row && value.is_some() {
                        clear(knob, None, window, cx)
                    }
                })
                .child("清除")
                .into_any_element(),
        );
        body.push(cfg_row(
            knob.label(),
            div()
                .flex()
                .flex_col()
                .gap(t().d(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(7.))
                        .child(stepper)
                        .child(
                            div()
                                .text_size(t().fs(9.))
                                .font_family("Consolas")
                                .text_color(rgb(t().p.faint))
                                .child(knob.unit()),
                        ),
                )
                .child(div().flex().items_center().gap(t().d(4.)).children(presets))
                .into_any_element(),
        ));
    }

    // ③ 最近记录（只列真知道的）。
    let recents = recent(view);
    let mut hist: Vec<AnyElement> = Vec::new();
    hist.push(
        div()
            .flex()
            .items_center()
            .justify_between()
            .pt(t().d(6.))
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .text_size(t().fs(9.))
            .text_color(rgb(t().p.faint))
            .child("最近记录")
            .child(format!("{} 条", recents.len()))
            .into_any_element(),
    );
    if recents.is_empty() {
        hist.push(
            div()
                .text_size(t().fs(9.))
                .text_color(rgb(t().p.faint))
                .child("还没有压缩记录；到触发点或 /compact 后会出现")
                .into_any_element(),
        );
    } else {
        for (left, right) in recents {
            hist.push(
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .text_size(t().fs(8.5))
                    .font_family("Consolas")
                    .text_color(rgb(t().p.muted))
                    .child(div().flex_none().w(t().d(118.)).child(left))
                    .child(div().flex_1().min_w(t().d(0.)).overflow_hidden().text_ellipsis().child(right))
                    .into_any_element(),
            );
        }
    }
    body.push(div().flex().flex_col().gap(t().d(3.)).children(hist).into_any_element());
    // 把「这些数字是从哪儿来的」说清楚：设置本身仍只有写端点（`POST :id/config`），
    // 但**生效值**由 `live.contextUsage` 带出来 —— 所以没设过的项写「引擎 x」是读到的，
    // 不是猜的；只有连 contextUsage 都没有时才退回「引擎默认」。
    body.push(
        div()
            .text_size(t().fs(9.))
            .text_color(rgb(t().p.faint))
            .child("会话设置只有写端点：这里显示的是 Desk 读到的回包 + 引擎生效值（live.contextUsage）")
            .into_any_element(),
    );

    let close = Rc::clone(&hooks.on_close);
    div()
        .id(ElementId::Name("compaction-popover".into()))
        // 窗口级那层罩子（点空白收起）会把 mousedown 派发到所有命中框；
        // 浮层自己吃掉它，点里面的按钮就只是点按钮（不然改一项就把浮层关了）。
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, _, cx| {
            cx.stop_propagation()
        })
        .flex()
        .flex_col()
        .w(px(width))
        .max_h(px(max_h))
        .bg(rgb(t().p.overlay))
        .rounded(t().r(10.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_strong))
        .shadow(vec![
            BoxShadow::new(t().d(0.), t().d(10.), hsla(0., 0., 0., 0.18)).blur_radius(t().d(24.)),
        ])
        // 窄窗矮窗：内容比可用高度还长时在浮层里滚（别把表头/表尾挤没）。
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(7.))
                .h(t().d(34.))
                .px(t().d(11.))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line))
                .bg(rgb(t().p.panel_alt))
                .child(
                    Icon::new(IconName::Settings)
                        .size(t().d(12.))
                        .text_color(rgb(t().p.muted)),
                )
                .child(
                    div()
                        .text_size(t().fs(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t().p.text))
                        .child("自动压缩设置"),
                )
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .font_family("Consolas")
                        .text_color(rgb(t().p.faint))
                        .child(match session {
                            Some(id) => format!("session #{id}"),
                            None => "session —".to_string(),
                        }),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id(ElementId::Name("cmp-close".into()))
                        .px(t().d(3.))
                        .text_size(t().fs(13.))
                        .text_color(rgb(t().p.muted))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(t().p.text)))
                        .on_click(move |event, window, cx| close(event, window, cx))
                        .child("×"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(8.))
                .px(t().d(11.))
                .pt(t().d(9.))
                .pb(t().d(10.))
                .children(body)
                .when_some(error.map(str::to_string), |el, msg| {
                    el.child(
                        div()
                            .px(t().d(7.))
                            .py(t().d(4.))
                            .rounded(t().r(4.))
                            .bg(rgb(t().p.danger_soft))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.danger_fg))
                            .child(msg),
                    )
                })
                .when_some(gated.map(str::to_string), |el, why| {
                    el.child(
                        div()
                            .px(t().d(7.))
                            .py(t().d(4.))
                            .rounded(t().r(4.))
                            .bg(rgb(t().p.warn_soft))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.warn))
                            .child(why),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(7.))
                .px(t().d(11.))
                .py(t().d(6.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line))
                .bg(rgb(t().p.panel_alt))
                .text_size(t().fs(9.))
                .text_color(rgb(t().p.muted))
                .child(
                    div()
                        .px(t().d(3.))
                        .rounded(t().r(3.))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line_strong))
                        .font_family("Consolas")
                        .text_color(rgb(t().p.text_2))
                        .child("/compact"),
                )
                .child("手动压缩（没有按钮）")
                .child(div().flex_1())
                .child("全局设置无端点 · 只改会话值"),
        )
        .into_any_element()
}

fn cfg_row(label: &str, value: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(t().d(8.))
        .child(
            div()
                .flex_none()
                .w(t().d(66.))
                .pt(t().d(2.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.muted))
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w(t().d(0.)).child(value))
        .into_any_element()
}

fn step_button(
    label: &'static str,
    dim: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(format!("cmp-step-{label}").into()))
        .flex()
        .items_center()
        .justify_center()
        .size(t().d(18.))
        .rounded(t().r(4.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .text_size(t().fs(11.))
        .text_color(rgb(t().p.text_2))
        .when(dim, |el| el.opacity(0.45))
        .when(!dim, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(rgb(t().p.hover)).border_color(rgb(t().p.line_strong)))
        })
        .on_click(move |_event: &ClickEvent, window, cx| {
            if !dim {
                on_click(window, cx)
            }
        })
        .child(label)
        .into_any_element()
}

// ── 摘要 entry：作为会话内容落地（`pi.compaction`） ──────────────────────

/// 一条 `pi.compaction` entry 的卡片：摘要正文 + firstKept 脚注。
///
/// demo 的 `before → after` 不画：那是 usage 记账（判据 12 归 Desk-A8），契约里
/// 也没有「压缩前后的上下文 token」这个数（见模块头）。
pub fn summary_entry(
    summary: &str,
    entry_id: &str,
    first_kept: Option<i64>,
    reason: Option<&str>,
) -> AnyElement {
    let body = crate::history::summary_plain(summary);
    div()
        .flex()
        .items_stretch()
        .w_full()
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(t().p.panel))
        .overflow_hidden()
        .shadow(vec![
            BoxShadow::new(t().d(0.), t().d(1.), hsla(0., 0., 0., 0.05)).blur_radius(t().d(3.)),
        ])
        // demo 是「1px 浅边框 + 3px 强调色左边」；GPUI 的边框只有一种颜色，
        // 所以左边那条用一根竖条画（跟 `border_l` 视觉一样，还不吃圆角）。
        .child(div().flex_none().w(t().d(3.)).bg(rgb(t().p.accent)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(3.))
                .flex_1()
                .min_w(t().d(0.))
                .px(t().d(10.))
                .py(t().d(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(7.))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text))
                .child(div().text_color(rgb(t().p.accent_fg)).child("⤒"))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("上下文压缩摘要"),
                )
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .font_family("Consolas")
                        .text_color(rgb(t().p.faint))
                        .child(match reason {
                            Some(reason) => format!("entry #{entry_id} · data.reason={reason}"),
                            None => format!("entry #{entry_id}"),
                        }),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .text_color(rgb(t().p.accent_fg))
                        .child("上下文事件，不是回答"),
                ),
        )
        .when(!body.is_empty(), |el| {
            el.child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.text_2))
                    .child(body),
            )
        })
        .child(
            div()
                .flex()
                .gap(t().d(12.))
                .pt(t().d(5.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(9.))
                .font_family("Consolas")
                .text_color(rgb(t().p.muted))
                .children(first_kept.map(|head| {
                    div()
                        .child(format!("firstKept {head} · 第 {head} 条起原样保留"))
                }))
                .child("压缩不删 entry"),
        ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // 精确导入，不用 `use super::*`：父模块顶上那句 `use gpui_kit::*` 会把 GPUI 的
    // 同名 `#[test]` 属性宏带进来，遮蔽 Rust 内置的 `#[test]`（症状是
    // 「recursion limit reached while expanding #[test]」，跟 `slash.rs` 那条同因）。
    use super::{
        KEEP_STEP, Knob, RESERVE_BASE, RESERVE_STEP, Tone, auto_on, effective, k, knobs_summary,
        lines, recent, set, set_enabled, status_line, step, tone,
    };
    use crate::compaction_state::{
        CompactionFailureView, CompactionRetry, CompactionRun, CompactionView, Trigger,
    };
    use nous_engine::types::CompactionSettings;
    use nous_engine::sse::{Boundary, ContextBoundary};

    fn run(trigger: Trigger, blocking: bool) -> CompactionRun {
        CompactionRun {
            task_id: Some(80),
            trigger,
            attempt: Some(1),
            blocking,
            retry: None,
        }
    }

    fn failure(trigger: Trigger, error: &str) -> CompactionFailureView {
        CompactionFailureView {
            task_id: Some(81),
            trigger,
            error: Some(error.into()),
        }
    }

    fn view() -> CompactionView {
        CompactionView::default()
    }

    #[test]
    fn 五种底色各认各的() {
        let mut v = view();
        assert_eq!(tone(&v), Tone::Idle, "什么都没发生");
        v.runs = vec![run(Trigger::Threshold, false)];
        assert_eq!(tone(&v), Tone::Run);
        v.runs = vec![run(Trigger::Threshold, true)];
        assert_eq!(tone(&v), Tone::Warn, "阻塞比不阻塞更该被看见");
        v.runs.clear();
        v.failure = Some(failure(Trigger::Overflow, "context too long"));
        assert_eq!(tone(&v), Tone::Fail);
        v.failure = None;
        v.last_summary_entry = Some(20);
        assert_eq!(tone(&v), Tone::Ok);
    }

    #[test]
    fn 卡上不编数字() {
        // 进行中：只有 trigger/task/attempt，不出现百分比。
        let mut v = view();
        v.runs = vec![run(Trigger::Manual, false)];
        let l = lines(&v, &None);
        assert_eq!(l.icon, "⟳");
        assert_eq!(l.title, "手动压缩");
        assert_eq!(l.sub, "task 80 · attempt 1");
        assert_eq!(l.right, "#80");
        assert_eq!(l.note, "摘要中");
        assert!(!l.sub.contains('%') && !l.note.contains('%'), "没有进度百分比");

        // 阻塞：‖ + warn 文案。
        v.runs = vec![run(Trigger::Threshold, true)];
        let l = lines(&v, &None);
        assert_eq!(l.icon, "‖");
        assert_eq!(l.sub, "task 80 · attempt 1 · blocking");

        // 退避：说清下次什么时候。
        v.runs[0].retry = Some(CompactionRetry {
            at: Some(1_700_000_010_000),
            error: Some("context too long".into()),
        });
        assert!(lines(&v, &None).note.starts_with("退避到 "), "退避写时刻，不写「还差」");
    }

    #[test]
    fn 失败原文照抄_成功才清() {
        let mut v = view();
        v.failure = Some(failure(Trigger::Overflow, "context too long"));
        let l = lines(&v, &None);
        assert_eq!(l.title, "压缩失败");
        assert_eq!(l.sub, "context too long", "原文逐字，不重写");
        assert_eq!(l.note, "保留到下一次成功摘要");

        // 自动关着：多一句「自动已关」。
        let off = Some(CompactionSettings {
            enabled: Some(false),
            ..Default::default()
        });
        assert!(lines(&v, &off).note.contains("自动已关"));

        // 摘要落地：失败由状态机清掉，卡走 ok。
        v.failure = None;
        v.last_summary_entry = Some(20);
        v.boundary = Some(ContextBoundary {
            start_entry_id: Some(10),
            boundary: Some(Boundary {
                entry_id: Some(20),
                kind: Some("pi.compaction".into()),
                head: serde_json::json!(10),
                ..Default::default()
            }),
            ..Default::default()
        });
        let l = lines(&v, &None);
        assert_eq!(l.title, "上下文已压缩");
        assert_eq!(l.sub, "摘要 #20 · firstKept 10");
    }

    #[test]
    fn 待触发只写设过的值() {
        let v = view();
        assert_eq!(lines(&v, &None).sub, "引擎默认");
        assert_eq!(knobs_summary(&None), "引擎默认");

        let settings = Some(CompactionSettings {
            enabled: None,
            reserve_tokens: Some(150_000),
            keep_recent_tokens: Some(16_000),
            background_tokens: Some(0),
            model_overrides: None,
        });
        assert_eq!(knobs_summary(&settings), "预留 150k · 保留最近 16k · 后台关");
        assert!(auto_on(&settings), "没写 enabled = 引擎默认，按开着算");
        let off = Some(CompactionSettings {
            enabled: Some(false),
            ..Default::default()
        });
        assert!(!auto_on(&off));
        assert_eq!(lines(&v, &off).title, "压缩（自动关）");
        assert!(lines(&v, &off).note.contains("/compact"));
    }

    #[test]
    fn 阈值按一下加减_整份带回() {
        // 没设过：从步进起点动，别的键不凭空出现。
        let next = step(&None, Knob::Reserve, RESERVE_STEP);
        assert_eq!(next.reserve_tokens, Some(RESERVE_BASE + RESERVE_STEP));
        assert_eq!(next.keep_recent_tokens, None);

        // 设过：只动这一项，其余原样带回去（引擎整值替换，漏了就被清）。
        let base = Some(CompactionSettings {
            enabled: Some(false),
            reserve_tokens: Some(150_000),
            keep_recent_tokens: Some(16_000),
            background_tokens: Some(32_000),
            model_overrides: None,
        });
        let next = step(&base, Knob::KeepRecent, KEEP_STEP);
        assert_eq!(next.keep_recent_tokens, Some(20_000));
        assert_eq!(next.enabled, Some(false), "开关不许被顺手清掉");
        assert_eq!(next.reserve_tokens, Some(150_000));
        assert_eq!(next.background_tokens, Some(32_000));

        // 减到负：夹到 0（引擎不收负数）。
        assert_eq!(step(&base, Knob::Reserve, -999_999).reserve_tokens, Some(0));

        // 清除：这一键缺席，其余还在。
        let cleared = set(&base, Knob::Background, None);
        assert_eq!(cleared.background_tokens, None);
        assert_eq!(cleared.reserve_tokens, Some(150_000));

        // 开关三态：None = 跟引擎默认。
        assert_eq!(set_enabled(&base, None).enabled, None);
        assert_eq!(set_enabled(&None, Some(true)).enabled, Some(true));
    }

    #[test]
    fn 最近记录只列真知道的() {
        let mut v = view();
        assert!(recent(&v).is_empty());
        v.runs = vec![run(Trigger::Threshold, false)];
        v.failure = Some(failure(Trigger::Overflow, "context too long"));
        v.last_summary_entry = Some(20);
        let rows = recent(&v);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].0.contains("运行中"));
        assert!(rows[1].0.contains("失败保留"));
        assert_eq!(rows[1].1, "context too long");
        assert!(rows[2].0.contains("#20"));
    }

    #[test]
    fn 压缩历史只列落地过的_entry() {
        use crate::compaction_state::CompactionRecord;
        let mut v = view();
        // 一条更早的、真的落地过的摘要：带触发器与时刻。
        v.history = vec![
            CompactionRecord {
                entry_id: 20,
                trigger: Trigger::Threshold,
                at: Some(1_700_000_000_000),
                first_kept: Some(10),
            },
            CompactionRecord {
                entry_id: 12,
                trigger: Trigger::Manual,
                at: None,
                first_kept: None,
            },
        ];
        v.last_summary_entry = Some(20);
        let rows = recent(&v);
        // 最新那条由「最近摘要」代表，历史从第二条起 —— 不念两遍。
        assert_eq!(rows.len(), 2, "最近摘要 + 一条历史：{rows:?}");
        assert!(rows[0].0.contains("#20"));
        assert!(rows[1].0.contains("#12") && rows[1].0.contains("手动"), "{rows:?}");
        assert_eq!(rows[1].1, "—", "引擎没给时刻就不编一个");
    }

    #[test]
    fn 状态行是一行_不换行() {
        let mut v = view();
        v.runs = vec![run(Trigger::Threshold, true)];
        let line = status_line(&v, &None);
        assert!(!line.contains('\n'));
        assert!(line.contains("自动 引擎默认"));
        assert!(line.contains("阈值 #80 attempt 1 blocking"));
        assert!(line.contains("失败 无"));
        assert!(!line.contains("引擎默认 · 引擎默认"), "别把默认值念两遍");
    }

    fn usage(used: i64) -> nous_engine::ContextUsage {
        let threshold = 200_000 - 16_384;
        nous_engine::ContextUsage {
            used_tokens: used,
            window_tokens: 200_000,
            reserve_tokens: 16_384,
            keep_recent_tokens: 20_000,
            threshold_tokens: threshold,
            background_tokens: 32_768,
            background_threshold_tokens: threshold - 32_768,
            remaining_tokens: threshold - used,
            enabled: true,
            model: "fake/m".into(),
            at: 1,
        }
    }

    #[test]
    fn 用量条只读引擎给的数() {
        // 引擎没给窗口（`live.contextUsage` 缺席）：整条不画，也不编 0%。
        let mut v = view();
        assert!(lines(&v, &None).usage.is_none(), "没窗口就不画条");
        assert!(!lines(&v, &None).note.contains("还差"), "没分母就不写「还差」");

        v.usage = Some(usage(96_400));
        let l = lines(&v, &None);
        let line = l.usage.clone().expect("有窗口就有条");
        assert_eq!(line.text, "96.4k / 183.6k", "已用 / 阻塞阈值");
        assert_eq!(line.note, "还差 87.2k");
        assert!(!line.past);
        assert!((line.ratio - 96_400. / 183_616.).abs() < 1e-6);
        assert_eq!(l.note, "还差 87.2k", "待触发时备注就写还差多少");

        // 越线：remaining 为负，说「还超」而不是负数。
        v.usage = Some(usage(190_000));
        let line = lines(&v, &None).usage.unwrap();
        assert!(line.past, "过阈值就是过阈值");
        assert_eq!(line.note, "已到点 · 还超 6.4k");
        assert_eq!(line.ratio, 1.0, "条夹到满格，不画到框外");

        // 生效值：没设过的项也读得到（不再一律「引擎默认」）。
        let u = v.usage.as_ref();
        assert_eq!(effective(Knob::Reserve, u), Some(16_384));
        assert_eq!(effective(Knob::KeepRecent, u), Some(20_000));
        assert_eq!(effective(Knob::Background, u), Some(32_768));
        assert_eq!(effective(Knob::Reserve, None), None);
    }

    #[test]
    fn 窗口为0等同于没给() {
        let mut v = view();
        let mut zero = usage(1_000);
        zero.window_tokens = 0;
        v.usage = Some(zero);
        assert!(lines(&v, &None).usage.is_none(), "窗口 0 不是窗口");
    }

    #[test]
    fn k_的口径跟_demo_一致() {
        assert_eq!(k(150_000), "150k");
        assert_eq!(k(96_400), "96.4k");
        assert_eq!(k(0), "0k");
    }
}
