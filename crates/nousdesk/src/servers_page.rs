//! 第七个 rail 项「服务器」：**A 叠层**卡组 + 详情条 + 添加/编辑表单（Desk#102）。
//!
//! 外观稿：`demo/server-deck-gpui/widths.html`（2026-12-07 用户拍板「A 叠层」并采纳
//! 断点建议；`decisions.md` 同一天那一条）。B/C 两版留在
//! `demo/server-deck-gpui/preview.html` 里，只为「当时还考虑过什么」还能查。
//!
//! ## GPUI 这一版没有 div transform
//!
//! 只能逐帧**重排**：位置（`left/top`）、尺寸（`w/h`）、字号倍率、透明度、阴影。
//! 所以「纵深」= 离当前卡越远 → 卡越小、越靠边、越淡。切换那 220ms 也是把
//! 这几个数从旧值插到新值（`with_animation` 每帧给 delta；`NOUS_REDUCED_MOTION=1`
//! 时直接落到终值）。
//!
//! ## 这个文件只画界面，不碰协议
//!
//! 连服务器 / 探测 / 切当前引擎都在 `app.rs`（`srv_select` / `srv_probe_one` 那些
//! 方法）。这里负责：几何（[`deck_metrics`]，纯函数 + 单测）、每台的状态投影
//! （[`Probe`] / [`classify`]，纯函数 + 单测）、渲染。
//!
//! **token 不回显**：编辑时输入框永远是空的，旁边只写「已保存 · ••••abcd」；
//! 留空 = 不改，填了 = 覆盖。删服务器 = 连 token 文件一起删（引擎那边的会话不动）。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::types::{Device, Machine};
use nous_engine::{Capabilities, EngineClient, EngineError};

use crate::app::{Desktop, NoticeKind};
use crate::servers::{self, Record, ServerId};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

// ── 几何（纯函数；数字全照 demo 的断点表） ─────────────────────

/// 窗口宽 < 这个数就收起「服务器列表」那一栏。
///
/// 跟模板页类别树的 `app::TREE_FOLD_W` 同一个数：两处都是「三栏装不下了」，
/// 用两个不同的阈值只会让人觉得界面在乱跳。
pub(crate) const LIST_FOLD_W: f32 = 1000.;
/// 窗口宽 < 这个数就退成单卡（只画当前卡 + 两侧箭头）。
pub(crate) const SINGLE_CARD_W: f32 = 720.;
/// 卡组占主区高度的比例（剩下的给详情条，详情条自己滚）。
pub(crate) const DECK_SHARE: f32 = 0.46;
/// 卡的高宽比（照 demo：440×300）。
pub(crate) const CARD_RATIO: f32 = 0.68;
pub(crate) const CARD_H_MAX: f32 = 340.;
pub(crate) const CARD_H_MIN: f32 = 150.;
/// 卡矮过这两档就依次减内容：先丢设备插图，再丢次要 chip。
pub(crate) const CARD_COMPACT_H: f32 = 232.;
pub(crate) const CARD_NO_ART_H: f32 = 196.;
/// 切换动画时长（demo 220ms；ticket 要求 180–400ms）。
pub(crate) const DECK_SWITCH: Duration = Duration::from_millis(220);
/// 标题栏 34 + 页头 56：卡组与详情条分的是剩下的高度。
const CHROME_H: f32 = 90.;

/// 一帧里卡组的全部尺寸。**不含「当前选中」** —— 那是状态，不是几何。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DeckMetrics {
    /// 列表栏在不在（宽窗三栏 / 窄窗两栏）。
    pub list: bool,
    /// 卡组可用宽度（窗口 − rail − 列表栏）。
    pub avail_w: f32,
    /// 卡组那一格的高度（详情条拿剩下的，自己滚）。
    pub deck_h: f32,
    pub card_w: f32,
    pub card_h: f32,
    /// 第 n 档离当前卡多远（像素）。下标 = 距离 0..=3。
    pub gap: [f32; 4],
    /// 尺寸 / 字号倍率（距离 0..=3）。
    pub scale: [f32; 4],
    /// 透明度（距离 0..=3）。
    pub opacity: [f32; 4],
    pub single: bool,
    /// 卡太矮：chip 只留「在线 / contract」。
    pub compact: bool,
    /// 卡更矮：连设备插图都不要了。
    pub no_art: bool,
}

/// 窗口尺寸 → 卡组尺寸。**唯一一份**：demo 里调过的断点直接搬过来。
///
/// `rail_w` / `list_w` 由调用方给（默认皮是 60 / 280）：这样单测不必开窗口，
/// 换皮之后卡组也不会算错宽度。
pub(crate) fn deck_metrics_with(
    w: f32,
    h: f32,
    rail_w: f32,
    list_w: f32,
) -> DeckMetrics {
    let list = w >= LIST_FOLD_W;
    let avail_w = (w - rail_w - if list { list_w } else { 0. }).max(0.);
    let (base_w, gap_r, single) = if w >= 1080. {
        ((avail_w * 0.47).clamp(380., 460.), [0., 0.47, 0.68, 0.82], false)
    } else if w >= 960. {
        ((avail_w * 0.48).clamp(360., 430.), [0., 0.46, 0.66, 0.80], false)
    } else if w >= SINGLE_CARD_W {
        ((avail_w * 0.52).clamp(320., 420.), [0., 0.50, 0.72, 0.86], false)
    } else {
        ((avail_w - 96.).clamp(280., 460.), [0., 0., 0., 0.], true)
    };
    // 纵向预算：剩下的 42% 交给卡，最矮夹在 150（再矮就只剩一条边）。
    let budget = ((h - CHROME_H) * 0.42).clamp(CARD_H_MIN, CARD_H_MAX);
    let card_h = (base_w * CARD_RATIO).min(budget);
    let card_w = base_w.min(card_h / CARD_RATIO);
    let deck_h = ((h - CHROME_H) * DECK_SHARE)
        .clamp(card_h + 24., 420.)
        .min((h - CHROME_H).max(card_h + 24.));
    DeckMetrics {
        list,
        avail_w,
        deck_h,
        card_w,
        card_h,
        gap: gap_r.map(|r| card_w * r),
        scale: [1., 0.82, 0.66, 0.55],
        opacity: [1., 0.95, 0.62, 0.34],
        single,
        compact: card_h < CARD_COMPACT_H,
        no_art: card_h < CARD_NO_ART_H,
    }
}

/// 生产路径：用当前皮的栏宽。
pub(crate) fn deck_metrics(w: f32, h: f32) -> DeckMetrics {
    let skin = t();
    deck_metrics_with(w, h, skin.rail_w, skin.list_w)
}

/// 动画开不开。默认开；`NOUS_REDUCED_MOTION=1` 关（无障碍 / 录屏 / 截图用）。
pub(crate) fn motion_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("NOUS_REDUCED_MOTION").ok().as_deref(),
            Some("1" | "true" | "yes")
        )
    })
}

fn lerp(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

// ── 每台的连接状态 ──────────────────────────────────────────

/// 探测失败的类型。分门别类是因为界面要说清「地址不通还是 token 不对」——
/// 都写「连不上」的话，用户会去改一个本来没错的地址（Desk#102 §3.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailKind {
    Unreachable,
    Unauthorized,
    Contract,
    Engine,
    /// 通了，但没给 capabilities（老引擎）—— 能力面按「不可用」处理，不猜。
    NoCaps,
}

impl FailKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Unreachable => "连不上",
            Self::Unauthorized => "token 不对",
            Self::Contract => "contract 不匹配",
            Self::Engine => "引擎报错",
            Self::NoCaps => "没有 capabilities",
        }
    }
}

/// 一台服务器「眼下是什么样」。**不是**持久状态：每次探测覆盖。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Probe {
    /// 还没探过（刚加上、或停用着）。
    Unknown,
    /// 正在探（按钮写「探测中…」）。
    Testing,
    Ok {
        contract: u32,
        caps: usize,
        faux: bool,
        /// `/v1/machines` 里的执行机器（字面量名字相同；拿不到就是空）。
        machines: Vec<Machine>,
    },
    Failed {
        kind: FailKind,
        detail: String,
    },
}

impl Probe {
    pub(crate) fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}

/// 把一次「device + capabilities」翻译成界面状态。**纯函数**，单测直接钉。
pub(crate) fn classify(
    got: Result<(Option<Device>, Option<Capabilities>), EngineError>,
    expected_contract: u32,
) -> Probe {
    match got {
        Ok((_, None)) => Probe::Failed {
            kind: FailKind::NoCaps,
            detail: "GET /v1/device 通了，但 /v1/capabilities 没回来 —— 老引擎按「能力不可用」处理"
                .to_string(),
        },
        Ok((dev, Some(caps))) => {
            if caps.contract != expected_contract {
                return Probe::Failed {
                    kind: FailKind::Contract,
                    detail: format!(
                        "客户端认 contract {expected_contract}，这台引擎回的是 {}",
                        caps.contract
                    ),
                };
            }
            Probe::Ok {
                contract: caps.contract,
                caps: caps.modules.len(),
                faux: dev.as_ref().and_then(|d| d.faux).unwrap_or(false),
                machines: Vec::new(),
            }
        }
        Err(EngineError::Engine { status, message, .. }) => Probe::Failed {
            kind: if matches!(status, 401 | 403) {
                FailKind::Unauthorized
            } else {
                FailKind::Engine
            },
            detail: match status {
                401 => format!("401：{message}（没有 token 与错 token 都是 401）"),
                403 => format!("403：{message}（token 没权限）"),
                _ => format!("{status}：{message}"),
            },
        },
        Err(EngineError::Http(e)) => Probe::Failed {
            kind: FailKind::Unreachable,
            detail: if e.is_timeout() {
                "请求超时（10s）—— DNS 解不出 / 端口没开 / 防火墙".to_string()
            } else {
                format!("{e}")
            },
        },
        Err(EngineError::Url(e)) => Probe::Failed {
            kind: FailKind::Unreachable,
            detail: format!("地址拼不起来：{e}"),
        },
    }
}

/// 一次探测打的东西：`GET /v1/device` → `GET /v1/capabilities`（顺序照 §3.1）。
pub(crate) async fn probe(host: &str, token: Option<&str>, expected: u32) -> Probe {
    let client = match EngineClient::with_token(host, Duration::from_secs(10), token) {
        Ok(c) => c,
        Err(e) => {
            return Probe::Failed {
                kind: FailKind::Unreachable,
                detail: e.to_string(),
            };
        }
    };
    let device = match client.device().await {
        Ok(d) => Some(d),
        // 设备信息拿不到不一定错（老引擎没这条），但 401 要立刻说清。
        Err(e @ EngineError::Engine { status: 401 | 403, .. }) => {
            return classify(Err(e), expected);
        }
        Err(_) => None,
    };
    let caps = client.capabilities().await.ok();
    let mut got = classify(Ok((device, caps)), expected);
    if let Probe::Ok { machines, .. } = &mut got {
        *machines = client
            .machines()
            .await
            .map(|catalog| catalog.machines)
            .unwrap_or_default();
    }
    got
}

// ── 页面状态 ────────────────────────────────────────────────

/// 添加 / 编辑表单。打开时填一次输入框，之后只读输入框。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Form {
    /// `None` = 新建。
    pub id: Option<ServerId>,
    /// 编辑时「已保存 · ••••abcd」那一行。
    pub token_hint: Option<String>,
}

/// 表单结果的语气。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Ok,
    Warn,
    Bad,
}

pub(crate) struct State {
    pub form: Option<Form>,
    pub name_input: Entity<InputState>,
    pub host_input: Entity<InputState>,
    pub token_input: Entity<InputState>,
    /// 每台最近一次探测结果（切走再切回来还看得见）。
    pub probe: HashMap<ServerId, Probe>,
    /// 正在探哪一台。
    pub testing: Option<ServerId>,
    /// 表单里「测试连接」的结果。
    pub form_result: Option<(String, Tone)>,
    pub form_ok: bool,
    pub form_busy: bool,
    /// 注册表读写失败（坏 JSON / 写不进去）。**不静默**，画在页头下面。
    pub error: Option<String>,
    /// 删除确认弹层。
    pub confirm_delete: Option<ServerId>,
    /// 执行机器只读清单（#172：不是服务器，不在本页建 CRUD）。
    pub machines_open: bool,
    /// 上一次的选中下标（动画起点）。
    pub anim_from: Option<usize>,
    /// 动画代号：切一次 +1，进 id → 换 id 才会重播。
    pub anim_seq: u64,
    /// 刚打开表单 / 刚打开页面：渲染帧里把输入框清一次（清值要 `&mut Window`）。
    pub fresh: std::cell::Cell<bool>,
}

impl State {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        Self {
            form: None,
            name_input: cx.new(|cx| InputState::new(window, cx).placeholder("家里那台")),
            host_input: cx
                .new(|cx| InputState::new(window, cx).placeholder("http://192.168.1.7:4789")),
            token_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("留空 = 不改")
                    .masked(true)
            }),
            probe: HashMap::new(),
            testing: None,
            form_result: None,
            form_ok: false,
            form_busy: false,
            error: None,
            confirm_delete: None,
            machines_open: false,
            anim_from: None,
            anim_seq: 0,
            fresh: std::cell::Cell::new(false),
        }
    }

    pub(crate) fn take_fresh(&self) -> bool {
        self.fresh.replace(false)
    }
}

// ── Desktop 上的动作 ────────────────────────────────────────

impl Desktop {
    pub(crate) fn srv_probe(&self, id: &ServerId) -> Probe {
        self.srv.probe.get(id).cloned().unwrap_or(Probe::Unknown)
    }

    /// 当前那台的 token 掩码（底条上显示「已保存」用）。
    pub(crate) fn srv_token_hint(&self, id: &ServerId) -> Option<String> {
        servers::read_token(id).map(|t| servers::mask(&t))
    }

    /// 打开「添加」：表单空白，token 框永远不回显。
    pub(crate) fn srv_open_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.srv.form = Some(Form { id: None, token_hint: None });
        self.srv.form_result = None;
        self.srv.form_ok = false;
        self.srv.form_busy = false;
        self.srv.fresh.set(true);
        self.srv.name_input.update(cx, |i, cx| i.set_value("", window, cx));
        self.srv.host_input.update(cx, |i, cx| i.set_value("", window, cx));
        self.srv.token_input.update(cx, |i, cx| i.set_value("", window, cx));
        cx.notify();
    }

    /// 打开「编辑」：名字 / 地址填进去，token 框留空 + 一行掩码提示。
    pub(crate) fn srv_open_edit(
        &mut self,
        id: &ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rec) = self.registry.get(id).cloned() else {
            return;
        };
        self.srv.form = Some(Form {
            id: Some(id.clone()),
            token_hint: self.srv_token_hint(id),
        });
        self.srv.form_result = None;
        self.srv.form_ok = false;
        self.srv.form_busy = false;
        self.srv.fresh.set(false);
        self.srv.name_input.update(cx, |i, cx| {
            i.set_value(rec.name.clone(), window, cx)
        });
        self.srv.host_input.update(cx, |i, cx| {
            i.set_value(rec.host.clone(), window, cx)
        });
        self.srv.token_input.update(cx, |i, cx| i.set_value("", window, cx));
        cx.notify();
    }

    pub(crate) fn srv_close_form(&mut self, cx: &mut Context<Self>) {
        self.srv.form = None;
        self.srv.form_result = None;
        self.srv.form_ok = false;
        self.srv.form_busy = false;
        cx.notify();
    }

    /// 「测试连接」：拿表单里**还没保存**的地址与 token 探一次。
    pub(crate) fn srv_test_form(&mut self, cx: &mut Context<Self>) {
        let host = self.srv.host_input.read(cx).value().trim().to_string();
        let typed = self.srv.token_input.read(cx).value().trim().to_string();
        // 编辑时留空 = 沿用盘上那份（否则「测试连接」永远 401）。
        let token = if typed.is_empty() {
            self.srv
                .form
                .as_ref()
                .and_then(|f| f.id.as_ref())
                .and_then(servers::read_token)
        } else {
            Some(typed)
        };
        self.srv.form_result = Some((
            "探测中… GET /v1/device → GET /v1/capabilities".into(),
            Tone::Warn,
        ));
        self.srv.form_ok = false;
        self.srv.form_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let got = run_probe(host, token).await;
            let _ = this.update(cx, |this, cx| {
                this.srv.form_busy = false;
                let (text, tone, ok) = match &got {
                    Probe::Ok { contract, caps, faux, .. } => (
                        format!(
                            "✓ 连接成功 · contract {contract} · capabilities {caps} 项{}",
                            if *faux { " · DEMO 引擎" } else { "" }
                        ),
                        Tone::Ok,
                        true,
                    ),
                    Probe::Failed { kind, detail } => {
                        (format!("✗ {}：{detail}", kind.label()), Tone::Bad, false)
                    }
                    _ => ("探测没有结果".to_string(), Tone::Bad, false),
                };
                this.srv.form_result = Some((text, tone));
                this.srv.form_ok = ok;
                cx.notify();
            });
        })
        .detach();
    }

    /// 「保存」。只有测通过才允许（按钮也灰着，这里是第二道闸）。
    pub(crate) fn srv_save_form(&mut self, cx: &mut Context<Self>) {
        if !self.srv.form_ok {
            self.srv.form_result = Some(("先「测试连接」通过再保存".into(), Tone::Bad));
            cx.notify();
            return;
        }
        let name = self.srv.name_input.read(cx).value().trim().to_string();
        let host = self.srv.host_input.read(cx).value().trim().to_string();
        let token = self.srv.token_input.read(cx).value().trim().to_string();
        let now = crate::local_store::now_secs();
        let editing = self.srv.form.as_ref().and_then(|f| f.id.clone());

        let outcome = match &editing {
            Some(id) => self
                .registry
                .update(id, Some(&name), Some(&host), now)
                .map(|()| id.clone()),
            None => self.registry.insert(&name, &host, now),
        };
        let id = match outcome {
            Ok(id) => id,
            Err(e) => {
                self.srv.form_result = Some((e, Tone::Bad));
                cx.notify();
                return;
            }
        };
        if !token.is_empty()
            && let Err(e) = servers::write_token(&id, &token)
        {
            self.srv.form_result = Some((e, Tone::Bad));
            cx.notify();
            return;
        }
        if let Err(e) = servers::save(&self.registry) {
            self.srv.error = Some(e);
        }
        let is_active = self.registry.active.as_ref() == Some(&id);
        if self.registry.active.is_none() {
            let _ = self.registry.set_active(&id);
            let _ = servers::save(&self.registry);
        }
        self.srv.form = None;
        self.srv.form_result = None;
        self.srv.error = None;
        if is_active || self.registry.active.as_ref() == Some(&id) {
            self.srv_select(id, cx);
        } else {
            self.srv_probe_one(id, cx);
        }
        cx.notify();
    }

    /// 切当前那台：写盘 → 换 `conn` → `connect()`（清旧视图、按新引擎重拉）。
    pub(crate) fn srv_select(&mut self, id: ServerId, cx: &mut Context<Self>) {
        if self.registry.active.as_ref() == Some(&id) {
            return;
        }
        let Some(rec) = self.registry.get(&id).cloned() else {
            return;
        };
        self.srv.anim_from = self.registry.active_index();
        self.srv.anim_seq = self.srv.anim_seq.wrapping_add(1);
        let _ = self.registry.set_active(&id);
        if let Err(e) = servers::save(&self.registry) {
            self.srv.error = Some(e);
        }
        self.conn = crate::config::Config {
            host: rec.host.clone(),
            token: servers::read_token(&id),
        };
        if rec.enabled {
            self.connect(cx);
            self.srv_probe_one(id, cx);
        } else {
            self.disconnect_local();
            cx.notify();
        }
    }

    /// 探一台服务器（当前那台 / 卡片上的「测试连接」都走这里）。
    pub(crate) fn srv_probe_one(&mut self, id: ServerId, cx: &mut Context<Self>) {
        let Some(rec) = self.registry.get(&id).cloned() else {
            return;
        };
        let token = servers::read_token(&id);
        self.srv.probe.insert(id.clone(), Probe::Testing);
        self.srv.testing = Some(id.clone());
        self.srv.anim_from = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let got = run_probe(rec.host.clone(), token).await;
            let _ = this.update(cx, |this, cx| {
                if this.srv.testing.as_ref() == Some(&id) {
                    this.srv.testing = None;
                }
                this.srv.probe.insert(id, got);
                cx.notify();
            });
        })
        .detach();
    }

    /// 停用 / 启用。停用不发新请求、不删本地数据；启用后重新探。
    pub(crate) fn srv_toggle(&mut self, id: ServerId, cx: &mut Context<Self>) {
        let Some(rec) = self.registry.get(&id).cloned() else {
            return;
        };
        let now = crate::local_store::now_secs();
        let _ = self.registry.set_enabled(&id, !rec.enabled, now);
        if let Err(e) = servers::save(&self.registry) {
            self.srv.error = Some(e);
        }
        if rec.enabled {
            if self.registry.active.as_ref() == Some(&id) {
                self.disconnect_local();
            }
            self.srv.probe.insert(id, Probe::Unknown);
            self.notify("已停用：不再发新请求，本地数据没动", NoticeKind::Info, cx);
        } else {
            self.srv_probe_one(id, cx);
        }
        cx.notify();
    }

    pub(crate) fn srv_ask_delete(&mut self, id: ServerId, cx: &mut Context<Self>) {
        self.srv.confirm_delete = Some(id);
        cx.notify();
    }

    pub(crate) fn srv_cancel_delete(&mut self, cx: &mut Context<Self>) {
        self.srv.confirm_delete = None;
        cx.notify();
    }

    /// 删除：注册表 + token 文件。**不碰引擎**（远端会话一条都不删）。
    pub(crate) fn srv_delete(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.srv.confirm_delete.clone() else {
            return;
        };
        let was_active = self.registry.active.as_ref() == Some(&id);
        self.registry.remove(&id);
        let _ = servers::write_token(&id, "");
        if let Err(e) = servers::save(&self.registry) {
            self.srv.error = Some(e);
        }
        self.srv.probe.remove(&id);
        self.srv.confirm_delete = None;
        if was_active {
            self.srv_switch_to_active(cx);
        }
        self.notify(
            "已删除（本地那条记录与它的 token 文件）",
            NoticeKind::Info,
            cx,
        );
        cx.notify();
    }

    /// 当前那台换了（删掉之后）：按新的 active 重连；一台不剩就断开。
    pub(crate) fn srv_switch_to_active(&mut self, cx: &mut Context<Self>) {
        match self.registry.active_record().cloned() {
            Some(rec) => {
                self.conn = crate::config::Config {
                    host: rec.host.clone(),
                    token: servers::read_token(&rec.id),
                };
                self.connect(cx);
            }
            None => self.disconnect_local(),
        }
        cx.notify();
    }

    /// 断开：不发请求，已有的视图快照留着（标 stale 是后续票的事，见 `验证.md`）。
    pub(crate) fn disconnect_local(&mut self) {
        self.engine = None;
        self.link = nous_engine::link::Link::Offline;
    }

    /// 服务器页的键位：`←` `→` 换卡，`Esc` 依次收「确认 / 表单」。
    ///
    /// 只在自己这一页吃键：别的页面 `← →` 有它们自己的用处（目录 / 列表导航）。
    pub(crate) fn srv_key(
        &mut self,
        key: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tab != crate::app::Tab::Servers {
            return false;
        }
        if self.srv.confirm_delete.is_some() {
            if key == "escape" {
                self.srv_cancel_delete(cx);
                return true;
            }
            return false;
        }
        if self.srv.form.is_some() {
            if key == "escape" {
                self.srv_close_form(cx);
                return true;
            }
            return false;
        }
        match key {
            "left" => {
                self.srv_step(-1, cx);
                true
            }
            "right" => {
                self.srv_step(1, cx);
                true
            }
            _ => false,
        }
    }

    /// 卡片左右箭头：在注册表里走一格。
    pub(crate) fn srv_step(&mut self, dir: i32, cx: &mut Context<Self>) {
        let n = self.registry.servers.len();
        if n == 0 {
            return;
        }
        let cur = self.registry.active_index().unwrap_or(0) as i32;
        let next = (cur + dir).clamp(0, n as i32 - 1);
        if next == cur {
            return;
        }
        let id = self.registry.servers[next as usize].id.clone();
        self.srv_select(id, cx);
    }
}

/// 探测任务：tokio 没起也要给一个能画的结果，不 panic。
async fn run_probe(host: String, token: Option<String>) -> Probe {
    let expected = crate::capability::CLIENT_CONTRACT;
    match crate::TOKIO.get().cloned() {
        Some(h) => {
            // 交给 tokio 的任务要 `'static`：把两个入参搬进去，别借。
            let host_owned = host;
            let token_owned = token;
            match h
                .spawn(async move { probe(&host_owned, token_owned.as_deref(), expected).await })
                .await
            {
                Ok(p) => p,
                Err(_) => Probe::Failed {
                    kind: FailKind::Unreachable,
                    detail: "探测任务挂了".into(),
                },
            }
        }
        None => Probe::Failed {
            kind: FailKind::Unreachable,
            detail: "tokio 没起".into(),
        },
    }
}

// ── 渲染 ────────────────────────────────────────────────────

pub(crate) fn render(desk: &Desktop, window: &mut Window, cx: &mut Context<Desktop>) -> AnyElement {
    if desk.srv.take_fresh() {
        desk.srv
            .name_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        desk.srv
            .host_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        desk.srv
            .token_input
            .update(cx, |i, cx| i.set_value("", window, cx));
    }
    let vp = window.viewport_size();
    let m = deck_metrics(vp.width.as_f32(), vp.height.as_f32());

    // 宽窗三栏：rail（外面）+ 服务器清单 + （页头 / 卡组 / 详情条）。
    // 窄窗把清单收进页头那颗「服务器 ▾」里（跟 demo 的断点表一致）。
    let mut right = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(t().d(0.))
        .h_full()
        .child(render_head(desk, &m, cx));

    if let Some(err) = desk.srv.error.clone() {
        right = right.child(
            div()
                .px(t().d(14.))
                .py(t().d(8.))
                .bg(rgb(t().p.danger_soft))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.danger_fg))
                .child(format!("配置读写出错（文件没动）：{err}")),
        );
    }

    right = right
        .child(render_deck(desk, &m, cx))
        .child(render_strip(desk, &m, cx));

    let mut root = div()
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .overflow_hidden();
    if m.list {
        root = root.child(render_list(desk, cx));
    }
    root = root.child(right);

    if desk.srv.confirm_delete.is_some() {
        root = root.child(render_delete_confirm(desk, cx));
    }
    if desk.srv.form.is_some() {
        root = root.child(render_form(desk, cx));
    }
    if desk.srv.machines_open {
        root = root.child(render_machines(desk, cx));
    }
    root.into_any_element()
}

/// 左栏：服务器清单（宽窗才有）。跟卡组看同一份注册表与同一个「当前」。
fn render_list(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let n = desk.registry.servers.len();
    let cur = desk.registry.active_index().unwrap_or(0);
    let mut col = div()
        .flex()
        .flex_col()
        .w(px(t().list_w))
        .flex_none()
        .h_full()
        .min_h(t().d(0.))
        .bg(rgb(t().p.list_bg))
        .border_r(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex()
                .items_center()
                .px(t().d(14.))
                .pt(t().d(14.))
                .pb(t().d(6.))
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.faint))
                .child(format!("服务器 · {n}")),
        );

    let mut rows = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(t().d(0.))
        .overflow_hidden()
        .px(t().d(8.))
        .pb(t().d(14.));
    for (i, rec) in desk.registry.servers.iter().enumerate() {
        let probe = desk.srv_probe(&rec.id);
        let selected = i == cur;
        let id = rec.id.clone();
        let led = if !rec.enabled {
            t().p.faint
        } else if probe.is_ok() {
            t().p.ok
        } else if matches!(probe, Probe::Testing) {
            t().p.warn
        } else {
            t().p.badge
        };
        rows = rows.child(
            div()
                .id(ElementId::Name(format!("srv-row-{}", rec.id).into()))
                .flex()
                .flex_col()
                .gap(t().d(2.))
                .px(t().d(10.))
                .py(t().d(7.))
                .rounded(t().r(6.))
                .cursor_pointer()
                .when(selected, |el| el.bg(rgb(t().p.selected)))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .min_w(t().d(0.))
                        .child(
                            div()
                                .truncate()
                                .flex_1()
                                .text_size(t().fs(12.5))
                                .text_color(rgb(if selected {
                                    t().p.accent_fg
                                } else {
                                    t().p.text
                                }))
                                .child(rec.name.clone()),
                        )
                        .child(dot(led)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(rec.address_summary()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.srv_select(id.clone(), cx);
                })),
        );
    }
    col.child(rows).into_any_element()
}

fn render_head(desk: &Desktop, m: &DeckMetrics, cx: &mut Context<Desktop>) -> AnyElement {
    let idx = desk.registry.active_index().unwrap_or(0);
    let cur = desk.registry.servers.get(idx);
    let narrow = !m.list;

    let mut title = div()
        .flex()
        .flex_col()
        .gap(t().d(2.))
        .min_w(t().d(0.))
        .child(
            div()
                .text_size(t().fs(14.))
                .text_color(rgb(t().p.text))
                .child("服务器"),
        );
    if !narrow {
        title = title.child(
            div()
                .truncate()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child("Desk 管 Nous 连接 · 执行机器在元素库 element-ssh（不是服务器）"),
        );
    }

    let mut head = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .h(t().d(56.))
        .flex_none()
        .px(t().d(16.))
        .bg(rgb(t().p.list_bg))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(title);

    // 窄窗：列表栏收起，页头留一颗「服务器 ▾」—— 点一下在卡组里走一格。
    if narrow {
        head = head.child(
            div()
                .id(ElementId::Name("srv-picker".into()))
                .flex()
                .items_center()
                .gap(t().d(6.))
                .px(t().d(9.))
                .py(t().d(5.))
                .rounded(t().r(6.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .bg(rgb(t().p.panel))
                .cursor_pointer()
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .max_w(t().d(150.))
                        .truncate()
                        .text_size(t().fs(12.))
                        .text_color(rgb(t().p.text_2))
                        .child(cur.map(|r| r.name.clone()).unwrap_or_else(|| "还没服务器".into())),
                )
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .text_color(rgb(t().p.faint))
                        .child("▾"),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.srv_step(1, cx))),
        );
    }

    head.child(div().flex_1())
        .child(button_pill(
            "srv-newchat",
            "＋ 新会话",
            false,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.tab = crate::app::Tab::Chats;
                this.newchat.open = true;
                cx.notify();
            }),
        ))
        .child(button_pill(
            "srv-add",
            if narrow { "＋ 新卡" } else { "＋ 插入新卡" },
            true,
            cx.listener(|this, _: &ClickEvent, window, cx| this.srv_open_new(window, cx)),
        ))
        .into_any_element()
}

fn button_pill(
    id: &'static str,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg, border) = if primary {
        (t().p.accent, t().p.on_accent, t().p.accent)
    } else {
        (t().p.panel, t().p.text_2, t().p.line)
    };
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .px(t().d(13.))
        .py(t().d(6.))
        .rounded(t().r(6.))
        .bg(rgb(bg))
        .border(t().d(1.))
        .border_color(rgb(border))
        .text_size(t().fs(12.))
        .text_color(rgb(fg))
        .cursor_pointer()
        .hover(|el| {
            el.bg(rgb(if primary {
                t().p.accent_hover
            } else {
                t().p.hover
            }))
        })
        .child(label)
        .on_click(on_click)
        .into_any_element()
}

fn render_deck(desk: &Desktop, m: &DeckMetrics, cx: &mut Context<Desktop>) -> AnyElement {
    let n = desk.registry.servers.len();
    let cur = desk.registry.active_index().unwrap_or(0);
    let from = desk.srv.anim_from.unwrap_or(cur);
    let seq = desk.srv.anim_seq;

    let mut deck = div()
        .relative()
        .flex_none()
        .w_full()
        .h(px(m.deck_h))
        .min_h(t().d(0.))
        .overflow_hidden()
        .bg(rgb(t().p.panel));

    if n == 0 {
        return deck
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.faint))
                    .child("还没有服务器 —— 点右上角「＋ 插入新卡」。"),
            )
            .into_any_element();
    }

    // 左箭头：还在「上一张」的方向就亮着。
    deck = deck
        .child(deck_arrow(true, cur > 0, m.deck_h, cx))
        .child(deck_arrow(false, cur + 1 < n, m.deck_h, cx));

    let visible = |d: i32| if m.single { d == 0 } else { d.abs() <= 2 };
    // **远的先画、当前最后**：GPUI 是后者盖前者，按自然下标画会让 02/03 压住当前卡。
    let mut order: Vec<i32> = (0..n as i32)
        .filter(|i| visible(*i - cur as i32) || visible(*i - from as i32))
        .collect();
    order.sort_by_key(|i| -((*i - cur as i32).abs()));
    for i in order {
        let i = i as usize;
        let rec = &desk.registry.servers[i];
        let d_to = i as i32 - cur as i32;
        let d_from = i as i32 - from as i32;
        let probe = desk.srv_probe(&rec.id);
        deck = deck.child(render_card(m, n, i, d_to, d_from, rec, &probe, seq, cx));
    }
    deck.into_any_element()
}

fn deck_arrow(
    left: bool,
    enabled: bool,
    deck_h: f32,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let label = if left { "‹" } else { "›" };
    let id = if left { "srv-prev" } else { "srv-next" };
    let dir = if left { -1 } else { 1 };
    div()
        .id(ElementId::Name(id.into()))
        .absolute()
        .top(px((deck_h - 32.) / 2.))
        .when(left, |el| el.left(t().d(10.)))
        .when(!left, |el| el.right(t().d(10.)))
        .mt(px(0.))
        .size(t().d(32.))
        .rounded_full()
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .flex()
        .items_center()
        .justify_center()
        .text_size(t().fs(14.))
        .text_color(rgb(if enabled { t().p.text_2 } else { t().p.faint }))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|el| el.bg(rgb(t().p.hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.srv_step(dir, cx);
                }))
        })
        .child(label)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    m: &DeckMetrics,
    total: usize,
    i: usize,
    d_to: i32,
    d_from: i32,
    rec: &Record,
    probe: &Probe,
    seq: u64,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let ad_to = d_to.unsigned_abs().min(3) as usize;
    let ad_from = d_from.unsigned_abs().min(3) as usize;
    let selected = d_to == 0;

    let geo = |d: i32, ad: usize| {
        let s = m.scale[ad];
        let w = m.card_w * s;
        let h = m.card_h * s;
        let x = if d == 0 { 0. } else { m.gap[ad] * d.signum() as f32 };
        (
            (m.avail_w - w) / 2. + x,
            (m.deck_h - h) / 2.,
            w,
            h,
            if d == 0 { 1. } else { m.opacity[ad] },
        )
    };
    let (l0, t0, w0, h0, o0) = geo(d_from, ad_from);
    let (l1, t1, w1, h1, o1) = geo(d_to, ad_to);

    let scale = m.scale[ad_to];
    let fs = 13. * scale.max(0.78);

    let mut card = div()
        .id(ElementId::Name(format!("srv-card-{}", rec.id).into()))
        .absolute()
        .left(px(l1))
        .top(px(t1))
        .w(px(w1))
        .h(px(h1))
        .px(t().d(14. * scale.max(0.9)))
        .py(t().d(12. * scale.max(0.9)))
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .rounded(t().r(14.))
        .border(t().d(1.))
        .border_color(rgb(if selected { t().p.accent } else { t().p.line_strong }))
        .bg(rgb(t().p.panel))
        .opacity(o1)
        .cursor_pointer()
        .overflow_hidden()
        .when(selected, |el| el.shadow_lg())
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .min_w(t().d(0.))
                .child(
                    div()
                        .truncate()
                        .text_size(t().fs(fs))
                        .text_color(rgb(if selected { t().p.text } else { t().p.text_2 }))
                        .child(rec.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(t().fs(9.5 * scale.max(0.78)))
                        .text_color(rgb(t().p.faint))
                        .child(format!("{:02} / {:02}", i + 1, total)),
                ),
        )
        .child(
            div()
                .truncate()
                .text_size(t().fs(10.5 * scale.max(0.78)))
                .text_color(rgb(t().p.muted))
                .child(rec.address_summary()),
        );

    if m.no_art {
        card = card.child(div().flex_1());
    } else {
        card = card.child(
            div()
                .flex_1()
                .min_h(t().d(0.))
                .flex()
                .items_center()
                .justify_center()
                .child(device_art(probe.is_ok(), rec.enabled)),
        );
    }

    let mut chips = div()
        .flex()
        .flex_wrap()
        .gap(t().d(5.))
        .child(status_pill(probe, rec.enabled));
    if !m.compact {
        if let Probe::Ok { contract, .. } = probe {
            chips = chips.child(chip(format!("contract {contract}")));
        } else {
            chips = chips.child(chip("contract —".to_string()));
        }
    }
    card = card.child(chips);

    let id = rec.id.clone();
    let clickable = card.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
        this.srv_select(id.clone(), cx);
    }));

    let animated = clickable.with_animation(
        // id 里带 seq：换一张卡才重播；同一张不重播。
        ElementId::Name(format!("srv-card-anim-{}-{}", rec.id, seq).into()),
        Animation::new(DECK_SWITCH).with_easing(ease_out_quint()),
        move |el, delta| {
            if !motion_on() {
                return el.opacity(o1);
            }
            el.left(px(lerp(l0, l1, delta)))
                .top(px(lerp(t0, t1, delta)))
                .w(px(lerp(w0, w1, delta)))
                .h(px(lerp(h0, h1, delta)))
                .opacity(lerp(o0, o1, delta))
        },
    );
    animated.into_any_element()
}

/// 卡片中间那台「设备」：三层槽 + 三个灯（照 demo 的机箱画法）。
fn device_art(online: bool, enabled: bool) -> AnyElement {
    let body = if enabled { t().p.surface } else { t().p.disabled };
    let led = if online { t().p.ok } else { t().p.badge };
    let link = if online { t().p.accent } else { t().p.faint };
    div()
        .flex()
        .flex_col()
        .gap(t().d(5.))
        .w(t().d(150.))
        .p(t().d(10.))
        .rounded(t().r(8.))
        .bg(rgb(body))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_strong))
        .child(slot(t().p.line))
        .child(slot(t().p.line))
        .child(slot(t().p.line))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(5.))
                .child(dot(led))
                .child(dot(link))
                .child(dot(t().p.warn))
                .child(div().flex_1())
                .child(
                    div()
                        .w(t().d(46.))
                        .h(t().d(6.))
                        .rounded_full()
                        .bg(rgb(t().p.line_soft)),
                ),
        )
        .into_any_element()
}

fn slot(color: u32) -> AnyElement {
    div()
        .h(t().d(8.))
        .w_full()
        .rounded(t().r(2.))
        .bg(rgb(color))
        .into_any_element()
}

fn dot(color: u32) -> AnyElement {
    div()
        .size(t().d(7.))
        .flex_none()
        .rounded_full()
        .bg(rgb(color))
        .into_any_element()
}

fn chip(text: String) -> AnyElement {
    div()
        .px(t().d(6.))
        .py(t().d(1.))
        .rounded(t().r(4.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .text_size(t().fs(10.))
        .text_color(rgb(t().p.text_2))
        .child(text)
        .into_any_element()
}

fn status_pill(probe: &Probe, enabled: bool) -> AnyElement {
    let (text, bg, fg) = if !enabled {
        ("○ 已停用".to_string(), t().p.hover, t().p.muted)
    } else {
        match probe {
            Probe::Testing => ("探测中…".to_string(), t().p.warn_soft, t().p.warn),
            Probe::Ok { .. } => ("● 在线".to_string(), t().p.accent_soft, t().p.accent_fg),
            Probe::Failed { .. } => ("○ 离线".to_string(), t().p.danger_soft, t().p.danger_fg),
            Probe::Unknown => ("○ 未探测".to_string(), t().p.hover, t().p.muted),
        }
    };
    div()
        .px(t().d(7.))
        .py(t().d(1.))
        .rounded(t().r(4.))
        .bg(rgb(bg))
        .text_size(t().fs(10.))
        .text_color(rgb(fg))
        .child(text)
        .into_any_element()
}

fn render_strip(desk: &Desktop, m: &DeckMetrics, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(rec) = desk.registry.active_record().cloned() else {
        return div()
            .flex_1()
            .min_h(t().d(0.))
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .bg(rgb(t().p.panel_alt))
            .px(t().d(18.))
            .py(t().d(14.))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.muted))
            .child("还没有服务器。添加一台之后，会话 / 模板 / 元素都按它来。")
            .into_any_element();
    };
    let probe = desk.srv_probe(&rec.id);
    let hint = desk.srv_token_hint(&rec.id);
    let id = rec.id.clone();

    let caps_line = match &probe {
        Probe::Ok { contract, caps, faux, machines } => format!(
            "GET /v1/capabilities 已返回 · contract {contract} · {caps} 项{}{}",
            if *faux { " · DEMO" } else { "" },
            if machines.is_empty() {
                String::new()
            } else {
                format!(" · /v1/machines {} 台", machines.len())
            }
        ),
        Probe::Failed { kind, detail } => format!("{}：{detail}", kind.label()),
        Probe::Testing => "探测中…".to_string(),
        Probe::Unknown => "未探测 —— 停用中，不发请求".to_string(),
    };
    let machines_line = match &probe {
        Probe::Ok { machines, .. } if !machines.is_empty() => format!(
            "{} 台：{}",
            machines.len(),
            machines
                .iter()
                .map(|machine| machine.name.clone())
                .collect::<Vec<_>>()
                .join(" · ")
        ),
        Probe::Ok { .. } => "未配置远端执行机器（元素库 element-ssh 组）".to_string(),
        _ => "未探测".to_string(),
    };

    let row = |k: &'static str, v: AnyElement| {
        div()
            .flex()
            .gap(t().d(10.))
            .min_w(t().d(0.))
            .text_size(t().fs(11.5))
            .child(
                div()
                    .flex_none()
                    .w(t().d(76.))
                    .text_color(rgb(t().p.muted))
                    .child(k),
            )
            .child(v)
            .into_any_element()
    };
    let mono = |s: String, color: u32| {
        div()
            .min_w(t().d(0.))
            .text_size(t().fs(11.))
            .text_color(rgb(color))
            .child(s)
            .into_any_element()
    };

    let info = div()
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .flex_1()
        .min_w(t().d(0.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .flex_wrap()
                .child(
                    div()
                        .text_size(t().fs(14.))
                        .text_color(rgb(t().p.text))
                        .child(rec.name.clone()),
                )
                .child(status_pill(&probe, rec.enabled)),
        )
        .child(row("地址", mono(rec.host.clone(), t().p.text_2)))
        .child(row(
            "Token",
            mono(
                hint.map(|h| format!("{h}（已保存 · 不回显）"))
                    .unwrap_or_else(|| "未保存".into()),
                t().p.text_2,
            ),
        ))
        .child(row(
            "capabilities",
            div()
                .min_w(t().d(0.))
                .text_size(t().fs(11.5))
                .text_color(rgb(if probe.is_ok() {
                    t().p.text_2
                } else {
                    t().p.danger_fg
                }))
                .child(caps_line)
                .into_any_element(),
        ))
        .child(row(
            "执行机器",
            div()
                .min_w(t().d(0.))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child(machines_line)
                .into_any_element(),
        ));

    let actions = div()
        .flex()
        .flex_wrap()
        .flex_none()
        .items_center()
        .gap(t().d(8.))
        .justify_end()
        .max_w(t().d(420.))
        .child(button_pill("srv-edit", "编辑", false, {
            let id = id.clone();
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.srv_open_edit(&id, window, cx)
            })
        }))
        .child(button_pill(
            "srv-toggle",
            if rec.enabled { "停用" } else { "启用" },
            false,
            {
                let id = id.clone();
                cx.listener(move |this, _: &ClickEvent, _, cx| this.srv_toggle(id.clone(), cx))
            },
        ))
        .child(button_pill("srv-test", "测试连接", false, {
            let id = id.clone();
            cx.listener(move |this, _: &ClickEvent, _, cx| this.srv_probe_one(id.clone(), cx))
        }))
        .child(button_pill(
            "srv-ssh",
            "执行机器",
            false,
            // #172：SSH 机器是**所选 Nous 的执行环境**，不是另一台服务器。
            // 这里给一份只读清单 + 元素库入口，不在服务器页再长一份 CRUD。
            // 没探过就先探一次：空清单不能冒充「没有机器」。
            {
                let id = id.clone();
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.srv.machines_open = true;
                    if !matches!(
                        this.srv_probe(&id),
                        Probe::Ok { .. } | Probe::Testing
                    ) {
                        this.srv_probe_one(id.clone(), cx);
                    } else {
                        cx.notify();
                    }
                })
            },
        ))
        .child(button_pill("srv-delete", "删除", false, {
            let id = id.clone();
            cx.listener(move |this, _: &ClickEvent, _, cx| this.srv_ask_delete(id.clone(), cx))
        }));

    div()
        .flex()
        .flex_1()
        .items_start()
        .min_h(t().d(0.))
        .gap(t().d(18.))
        .px(t().d(18.))
        .py(t().d(14.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(t().p.panel_alt))
        .overflow_hidden()
        .when(!m.list, |el| el.flex_wrap())
        .child(info)
        .child(actions)
        .into_any_element()
}

/// 执行机器只读清单（#172）：列出所选 Nous 的 `GET /v1/machines` 投影。
///
/// **不在这里新建/编辑机器**：SSH 机器是元素库 `element-ssh` 组的 `machine` 包，
/// 私钥只存 `credential://` 引用。服务器页只回答「这台 Nous 有哪些执行机器」。
fn render_machines(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let probe = desk
        .registry
        .active_record()
        .map(|rec| desk.srv_probe(&rec.id))
        .unwrap_or(Probe::Unknown);
    let machines = match &probe {
        Probe::Ok { machines, .. } => machines.clone(),
        _ => Vec::new(),
    };

    let mut rows = div().flex().flex_col().gap(t().d(6.)).w_full();
    // 只有「真的探过且成功、且清单为空」才能说「没有机器」。离线 / 探测中 / 没探过
    // 一律照实说 —— 把「连不上」说成「没有执行机器」是同一类误导（Desk#102 评审）。
    match &probe {
        Probe::Unknown => {
            rows = rows.child(
                div()
                    .py(t().d(8.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.muted))
                    .child("还没探测这台服务器 —— 先「测试连接」。"),
            );
        }
        Probe::Testing => {
            rows = rows.child(
                div()
                    .py(t().d(8.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.muted))
                    .child("探测中…"),
            );
        }
        Probe::Failed { kind, detail } => {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(4.))
                    .py(t().d(8.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.danger_fg))
                    .child(format!("探测失败（{}）：{detail}", kind.label()))
                    .child(
                        div()
                            .text_color(rgb(t().p.muted))
                            .child("连不上时不能断言这台 Nous 没有机器 —— 先修连接再试。"),
                    ),
            );
        }
        Probe::Ok { machines, .. } if machines.is_empty() => {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(6.))
                    .py(t().d(8.))
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.muted))
                    .child("这台 Nous 还没给执行机器。")
                    .child(
                        "SSH 机器属于元素库的 element-ssh 组（machine 包）：user / host / port / \
                         defaultCwd / privateKeyRef。它不是另一台 Nous 服务器。",
                    ),
            );
        }
        Probe::Ok { .. } => {}
    }
    for machine in machines {
        let endpoint = match (machine.user.as_deref(), machine.addr.as_deref()) {
            (Some(user), Some(addr)) => format!(
                "{user}@{addr}{}",
                machine.port.map(|port| format!(":{port}")).unwrap_or_default()
            ),
            (None, Some(addr)) => addr.to_string(),
            _ => "连接参数不全".to_string(),
        };
        let cwd = machine
            .extra
            .get("defaultCwd")
            .or_else(|| machine.extra.get("cwd"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("未设 cwd")
            .to_string();
        rows = rows.child(
            div()
                .flex()
                .items_center()
                .gap(t().d(10.))
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(8.))
                .bg(rgb(t().p.surface))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(t().d(0.))
                        .child(
                            div()
                                .text_size(t().fs(12.5))
                                .text_color(rgb(t().p.text))
                                .child(machine.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(t().p.muted))
                                .child(format!("{endpoint} · cwd {cwd}")),
                        ),
                )
                .child(div().flex_1())
                .child(button_pill(
                    "srv-machine-elements",
                    "去元素库",
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.srv.machines_open = false;
                        this.tab = crate::app::Tab::Elements;
                        this.elements_state.focus_group = Some("element-ssh".into());
                        this.load_elements(false, cx);
                        cx.notify();
                    }),
                )),
        );
    }

    let card = div()
        .id(ElementId::Name("srv-machines-card".into()))
        .on_click(|_, _, cx: &mut App| cx.stop_propagation())
        .flex()
        .flex_col()
        .gap(t().d(12.))
        .w(t().d(520.))
        .max_h(t().d(520.))
        .p(t().d(18.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(t().fs(14.))
                                .text_color(rgb(t().p.text))
                                .child("执行机器"),
                        )
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(t().p.muted))
                                .child("Agent / 模型 / 凭证留在 Nous 宿主；命令在所选机器上跑"),
                        ),
                )
                .child(div().flex_1())
                .child(button_pill(
                    "srv-machines-close",
                    "关闭",
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.srv.machines_open = false;
                        cx.notify();
                    }),
                )),
        )
        .child(
            div()
                .id(ElementId::Name("srv-machines-scroll".into()))
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .child(rows),
        );

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(ElementId::Name("srv-machines-scrim".into()))
                .absolute()
                .inset_0()
                .bg(rgba(t().p.scrim))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.srv.machines_open = false;
                    cx.notify();
                })),
        )
        .child(card)
        .into_any_element()
}

fn render_delete_confirm(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(id) = desk.srv.confirm_delete.clone() else {
        return div().into_any_element();
    };
    let name = desk
        .registry
        .get(&id)
        .map(|r| r.name.clone())
        .unwrap_or_else(|| id.to_string());

    let card = div()
        .id(ElementId::Name("srv-del-card".into()))
        .on_click(|_, _, cx: &mut App| cx.stop_propagation())
        .flex()
        .flex_col()
        .gap(t().d(12.))
        .w(t().d(420.))
        .p(t().d(18.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .shadow_lg()
        .child(
            div()
                .text_size(t().fs(14.))
                .text_color(rgb(t().p.text))
                .child(format!("删除服务器「{name}」？")),
        )
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child(
                    "只删这台机器上的记录与 token 文件。引擎那边的会话一条都不动 —— \
                     想删远端会话得去聊天页自己删。",
                ),
        )
        .child(
            div()
                .flex()
                .gap(t().d(8.))
                .justify_end()
                .child(button_pill(
                    "srv-del-cancel",
                    "取消",
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| this.srv_cancel_delete(cx)),
                ))
                .child(button_pill(
                    "srv-del-ok",
                    "删除",
                    true,
                    cx.listener(|this, _: &ClickEvent, _, cx| this.srv_delete(cx)),
                )),
        );

    // 罩子在卡片**之前**：GPUI 后者盖前者；点罩子 = 取消（同 `archive_confirm`）。
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(ElementId::Name("srv-del-scrim".into()))
                .absolute()
                .inset_0()
                .bg(rgba(t().p.scrim))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.srv_cancel_delete(cx))),
        )
        .child(card)
        .into_any_element()
}

fn render_form(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.srv.form.as_ref() else {
        return div().into_any_element();
    };
    let editing = form.id.is_some();
    let token_hint = form.token_hint.clone().unwrap_or_default();

    let field = |label: &'static str, hint: String, input: AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap(t().d(5.))
            .child(
                div()
                    .flex()
                    .gap(t().d(6.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(label)
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.faint))
                            .child(hint),
                    ),
            )
            .child(input)
            .into_any_element()
    };

    let result = desk.srv.form_result.as_ref().map(|(text, tone)| {
        let (bg, fg) = match tone {
            Tone::Ok => (t().p.accent_soft, t().p.accent_fg),
            Tone::Warn => (t().p.warn_soft, t().p.warn),
            Tone::Bad => (t().p.danger_soft, t().p.danger_fg),
        };
        div()
            .px(t().d(11.))
            .py(t().d(8.))
            .rounded(t().r(6.))
            .bg(rgb(bg))
            .text_size(t().fs(11.5))
            .text_color(rgb(fg))
            .child(text.clone())
            .into_any_element()
    });

    let can_save = desk.srv.form_ok && !desk.srv.form_busy;
    let save = if can_save {
        button_pill(
            "srv-form-save",
            "保存",
            true,
            cx.listener(|this, _: &ClickEvent, _, cx| this.srv_save_form(cx)),
        )
    } else {
        // 灰着也要在：按钮去哪了比「灰」更难懂。
        div()
            .px(t().d(13.))
            .py(t().d(6.))
            .rounded(t().r(6.))
            .bg(rgb(t().p.disabled))
            .text_size(t().fs(12.))
            .text_color(rgb(t().p.muted))
            .child("保存")
            .into_any_element()
    };

    let card = div()
        .id(ElementId::Name("srv-form-card".into()))
        // 卡片自己是可点的：不然点空白处会落到底下那层罩子上，把表单关掉
        // （`archive_confirm` 的注释里记着同一个坑）。
        .on_click(|_, _, cx: &mut App| cx.stop_propagation())
        .flex()
        .flex_col()
        .gap(t().d(12.))
        .w(t().d(520.))
        .max_h(t().d(560.))
        .p(t().d(20.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .shadow_lg()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .text_size(t().fs(14.))
                .text_color(rgb(t().p.text))
                .child(if editing { "编辑服务器" } else { "添加服务器" })
                .child(chip("只存这台机器".to_string())),
        )
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child(
                    "地址与显示名进 servers.json；token 另存 0600 文件，不进日志、不回显、不进导出。",
                ),
        )
        .child(field(
            "显示名",
            String::new(),
            Input::new(&desk.srv.name_input).into_any_element(),
        ))
        .child(field(
            "Nous host",
            "带 http:// 或 https://".to_string(),
            Input::new(&desk.srv.host_input).into_any_element(),
        ))
        .child(field(
            "Token",
            if editing && !token_hint.is_empty() {
                "留空 = 不改".to_string()
            } else {
                "全程掩码".to_string()
            },
            Input::new(&desk.srv.token_input).into_any_element(),
        ))
        .children((editing && !token_hint.is_empty()).then(|| {
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child(format!("已保存 · {token_hint}（要换就填新的）"))
        }))
        .children(result)
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .child(button_pill(
                    "srv-form-test",
                    if desk.srv.form_busy { "探测中…" } else { "测试连接" },
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| this.srv_test_form(cx)),
                ))
                .child(save)
                .child(div().flex_1())
                .child(button_pill(
                    "srv-form-cancel",
                    "取消",
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| this.srv_close_form(cx)),
                )),
        );

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(ElementId::Name("srv-form-scrim".into()))
                .absolute()
                .inset_0()
                .bg(rgba(t().p.scrim))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.srv_close_form(cx))),
        )
        .child(card)
        .into_any_element()
}

// ── 单测（几何 + 探测分类；都不需要开窗口） ──────────────────

#[cfg(test)]
mod tests {
    // **别写 `use super::*`**：这一层会把文件顶部的 `use gpui_kit::*` 一起带进来，
    // GPUI 自己导出了一个 `test` 属性宏，于是模块里的 `#[test]` 解析到它、
    // 展开时又落到 `#[test]` —— 编译期无限递归（CI 报「recursion limit reached
    // while expanding `#[test]`」，指到的永远只是模块里第一个 test）。
    use super::{
        classify, deck_metrics_with, Capabilities, EngineError, FailKind, Probe, CARD_H_MIN,
        CARD_RATIO, CHROME_H,
    };

    const RAIL: f32 = 60.;
    const LIST: f32 = 280.;

    /// 断点表：三栏 / 两栏 / 单卡，且「卡永远塞得进可用宽度」。
    #[test]
    fn 断点与卡宽() {
        let cases = [
            (1440., true, false),
            (1280., true, false),
            (1080., true, false),
            (1000., true, false),
            (999., false, false),
            (960., false, false),
            (860., false, false),
            (720., false, false),
            (719., false, true),
            (640., false, true),
        ];
        for (w, list, single) in cases {
            let m = deck_metrics_with(w, 800., RAIL, LIST);
            assert_eq!(m.list, list, "w={w} 的列表栏判定");
            assert_eq!(m.single, single, "w={w} 的单卡判定");
            // **左右各一张（±1）必须整个塞进来**；±2 是「后面还有」的那道影，
            // demo 里就是让它贴边裁的（1000 / 960 那两档尤其明显），不算溢出。
            let reach = if m.single {
                m.card_w / 2.
            } else {
                m.gap[1] + m.card_w * m.scale[1] / 2.
            };
            assert!(reach <= m.avail_w / 2. + 1., "w={w}：卡组 {reach} 超出可用 {}/2", m.avail_w);
            if !m.single {
                assert!(m.gap[2] > m.gap[1], "w={w}：第二档得比第一档更靠外");
            }
            assert!((280. ..=460.).contains(&m.card_w), "w={w}：卡宽 {}", m.card_w);
        }
    }

    /// 高度预算：480 高的窗口里卡必须矮下来，不许顶出可视区。
    #[test]
    fn 矮窗里卡跟着矮() {
        let tall = deck_metrics_with(1280., 900., RAIL, LIST);
        let short = deck_metrics_with(1280., 480., RAIL, LIST);
        assert!(short.card_h < tall.card_h);
        assert!(short.card_h >= CARD_H_MIN);
        assert!(short.no_art, "196 以下就不画插图");
        assert!(!tall.no_art && !tall.compact, "高窗里别减内容");
        // 卡组 + 详情条必须分完剩下的高度。
        assert!(short.deck_h + 120. <= 480. - CHROME_H, "{} 挤爆了", short.deck_h);
    }

    /// 卡保持高宽比（宽度被高度截断时一起缩）。
    #[test]
    fn 卡保持高宽比() {
        for h in [480., 600., 800., 1200.] {
            let m = deck_metrics_with(1440., h, RAIL, LIST);
            let ratio = m.card_h / m.card_w;
            assert!(
                (ratio - CARD_RATIO).abs() < 0.02 || m.card_h == CARD_H_MIN,
                "{h}: {ratio}"
            );
        }
    }

    /// 401 / contract / 没 capabilities 各回各的话。
    ///
    /// 刻意不写 `assert_eq!(classify(...), Probe::…)`、也不用 `json!` 宏：
    /// `Result<(Option<Device>, Option<Capabilities>), EngineError>` 这套类型参数
    /// 叠上 `#[test]` + `json!` 的宏展开会顶穿默认的 recursion_limit
    /// （CI 报的是「recursion limit reached while expanding `#[test]`」，指到的行
    /// 还是模块里第一个 test —— 别按那行查）。这里改成 `matches!` + 取字段 + 字符串。
    #[test]
    fn 探测结果分类() {
        let expected = 2;
        let unauth: Probe = classify(
            Err(EngineError::Engine {
                status: 401,
                message: "no token".into(),
                body: None,
            }),
            expected,
        );
        match &unauth {
            Probe::Failed { kind, detail } => {
                assert_eq!(*kind, FailKind::Unauthorized);
                assert_eq!(detail, "401：no token（没有 token 与错 token 都是 401）");
            }
            other => panic!("401 该判成 Unauthorized，实际 {other:?}"),
        }

        let no_caps: Probe = classify(Ok((None, None)), expected);
        assert!(matches!(no_caps, Probe::Failed { kind: FailKind::NoCaps, .. }));

        // 老引擎（contract 1）→ 不猜，明说版本不匹配。
        let mismatched: Probe = classify(Ok((None, caps_json(1))), expected);
        assert!(matches!(
            mismatched,
            Probe::Failed { kind: FailKind::Contract, .. }
        ));

        // 对上了 → 记 contract / 模块数 / DEMO；机器清单还没拉，是空表。
        let ok: Probe = classify(Ok((None, caps_json(2))), expected);
        match ok {
            Probe::Ok { contract, caps, faux, machines } => {
                assert_eq!((contract, caps, faux), (2, 0, false));
                assert!(machines.is_empty());
            }
            other => panic!("contract 对上了该判 Ok，实际 {other:?}"),
        }
    }

    /// 造一份最小的 capabilities（字符串而不是 `json!`，见上面的注释）。
    fn caps_json(contract: u32) -> Option<Capabilities> {
        let text = format!(
            r#"{{"contract":{contract},"server":{{"name":"nous","version":"0.1.0"}},
                "modules":[],"runtime":{{"provider":{{"kind":"faux"}}}}}}"#
        );
        Some(serde_json::from_str(&text).expect("最小 capabilities 能解"))
    }

}
