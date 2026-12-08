//! 触发器工作台（视图 1）：清单 / 详情 / 代码 / 新建向导。
//!
//! 数据在同一个引擎地址的 `/v1/trigger-projects`，不从别处解析第二地址。
//! 三层是一个页面的三种深度：
//!
//! - 主界面：类别树 + 状态筛选 + 卡片网格
//! - 详情：右滑面板（盖卡片区、不盖类别栏）
//! - 代码：全宽（文件树 / 编辑 / 差异 / 发布）
//! - 新建向导：另一条支线（身份 → 参数 → 骨架 → 建）
//!
//! **保存 ≠ 发布**：保存只 `PUT /file` 落盘；发布是一个同步长请求
//! （cargo check → build → index → commit → push），中间进度拿不到，别假装五步并行。

fn t() -> crate::theme::Skin { crate::theme::cur() }

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{Icon, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use nous_engine::EngineError;
use nous_engine::triggers::{
    ArchivedTrigger, NewTrigger, TriggerFileMeta, TriggerItem, TriggerList, TriggerParam,
    TriggerPublish,
};

use crate::app::Desktop;
use crate::capability::{Feature, Gate};
use crate::trigger_history::{History, request_id as rollback_request_id};

const ARCHIVED: &str = "__archived__";
const UNCATEGORIZED: &str = "∅";

/// 三层 + 主界面。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Layer {
    Main,
    Detail,
    Code,
    /// Desk#65：触发流水宽层（820px，和代码层同一个交互位）。
    Fires,
    /// Desk#40：试跑宽层（820px，与代码 / 流水同一个交互位）。左栏事件 + 参数 + 运行，
    /// 右栏 STDOUT / STDERR / RESULT 常驻。
    Test,
    /// Desk#69：引用宽层（820px，左正向 / 右反向）。
    Refs,
    Wizard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusFilter {
    All,
    Ok,
    Dirty,
    Unpublished,
    Broken,
}

impl StatusFilter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Ok => "已发布",
            Self::Dirty => "有改动",
            Self::Unpublished => "未发布",
            Self::Broken => "清单坏了",
        }
    }
}

pub(crate) struct CodeState {
    pub name: Option<String>,
    pub files: Vec<TriggerFileMeta>,
    pub path: Option<String>,
    pub text: Entity<TextareaState>,
    pub etag: String,
    /// HEAD 里那一版；差异视图跟它比。
    pub base: String,
    pub busy: bool,
    pub publish: Option<TriggerPublish>,
    pub publish_error: Option<String>,
    pub notice: Option<(String, bool)>,
    pub diff: bool,
    /// 点「发布」先出这一屏检查单，确认后真跑。
    pub preflight: bool,
    /// 发布前那次「会弄坏谁」的问话结果（`GET .../preflight`，Nous#117）。
    /// 点「发布…」那一刻去问，失败 / 老内核没这个端点 → `Probe::Absent`（那一节不画，照常发布）。
    pub probe: crate::trigger_refs::Probe,
    /// 发布开始时刻（算「已用 37s」）；结束后换成总用时。
    pub publish_started: Option<std::time::Instant>,
    pub publish_elapsed: Option<u64>,
    /// 上一次发布碰上了 409（Nous#109 的 busy 锁）—— 「引擎那一趟还在跑」。
    ///
    /// 不是失败：界面上是提示，且底部按钮换成「上一趟跑完了，看结果」而不是再打一次。
    pub publish_busy: bool,
    /// 差异视图里被点开的那几段折叠（按折叠块起始下标记）。
    pub diff_open: std::collections::HashSet<usize>,
    /// 只读代码视图 → 编辑（Textarea）。保存后回到只读。
    pub editing: bool,
    /// Desk#66：`nous.json` 清单校验（防抖 / chip / 行号 / 保存拦截）。
    /// 纯逻辑在 `trigger_validate.rs`，这里只存一份状态。
    pub check: crate::trigger_validate::Validate,
}

/// 向导第 2 步的一个参数。文本字段用 `InputState`（中文输入法要正常），
/// 类型从闭集里挑、必填是个布尔，所以不用输入框。
pub(crate) struct ParamDraft {
    pub name: Entity<InputState>,
    pub label: Entity<InputState>,
    pub help: Entity<InputState>,
    pub default: Entity<InputState>,
    pub options: Entity<InputState>,
    pub kind: String,
    pub required: bool,
}

pub(crate) struct Wizard {
    pub step: u8,
    pub name: Entity<InputState>,
    pub summary: Entity<InputState>,
    pub category: Entity<InputState>,
    /// 第 2 步「参数声明」的主从编辑：左列表 + 右详情。
    pub params: Vec<ParamDraft>,
    pub param_sel: usize,
    pub busy: bool,
    pub err: Option<String>,
}

/// 类别节点右键菜单（和卡片右键同一套手感）。
pub(crate) struct CatMenu {
    pub label: String,
    pub x: f32,
    pub y: f32,
}

/// 新建 / 改名共用一个弹层，`rename: true` 时是改名。
pub(crate) struct CatForm {
    pub rename: bool,
    pub label: String,
    pub input: Entity<InputState>,
    pub err: Option<String>,
}

/// 详情页「类别」区的分配弹层：勾选这个触发器挂哪几类。
pub(crate) struct CatPick {
    pub name: String,
    /// 正在编辑的类别数组（含 `/` 的完整路径）。空 = 未分类。
    pub draft: Vec<String>,
    pub input: Entity<InputState>,
    pub busy: bool,
    pub err: Option<String>,
}

/// 类别改动攒着，等一次提交（引擎只写盘，commit + push 要显式同步）。
#[derive(Default)]
pub(crate) struct Commit {
    pub pending: usize,
    pub what: String,
    pub busy: bool,
    pub err: Option<String>,
    pub done: bool,
}

pub(crate) struct Confirm {
    pub open: bool,
    pub name: String,
    pub input: Entity<InputState>,
    /// `true` = 这次是「彻底删除」（不可逆），文案和按钮都要换一套。
    pub purge: bool,
}

/// 试跑宽层的状态（Desk#40，引擎半边 Nous#108）。
///
/// 以前这 11 个字段平铺在 `State` 上（`test_open` / `test_params` / …），跟
/// `History::new()` / `Fires::new()` / `Refs::new()` 不是一个规格 —— 一摊状态一个类型，
/// 各自的 `reset` 也归各自管。
pub(crate) struct Test {
    /// 宽层开着没有。**层级的真相仍是 `layer`**，这一格只给「关层时要不要留草稿」判。
    pub open: bool,
    /// 这一层是谁的（换触发器 / 关层时据此清）。
    pub name: Option<String>,
    /// 事件框（假的，喂进去就完）。文本跨次保留：改完再跑是这一层的主张。
    pub event: Entity<TextareaState>,
    /// 参数取值行（名字 / 类型 / 必填 / 选项 / 取值）：顺序照清单，不重排。
    pub params: Vec<crate::trigger_test::Row>,
    /// 与 `params` 同长、同下标的输入框（`select` 行是 `None`：那行走下拉）。
    pub inputs: Vec<Option<Entity<InputState>>>,
    /// 跑着（引擎一次跑完才回话，中间只有「已用 Ns」）。
    pub busy: bool,
    /// 开跑那一刻（算「已用 Ns」）。
    pub started: Option<std::time::Instant>,
    /// 最近一次的回包（六格；`ok:false` 也是它，那是结果不是错误）。
    pub out: Option<nous_engine::triggers::TriggerTestOut>,
    /// 协议层的错（404 / 409 / 网络）：引擎原文，不美化。
    pub err: Option<String>,
    /// 事件框的**本地**校验（不是合法 JSON 时一句话，框边标红）。
    pub event_err: Option<String>,
    /// 哪个 `select` 行的下拉开着。
    pub select_open: Option<usize>,
}

impl Test {
    fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        // 事件框初值一段示例事件 —— 空态给模板比空白好（照着改一下就能跑）。
        let event = cx.new(|cx| TextareaState::new(window, cx));
        event.update(cx, |s, cx| {
            s.set_value(crate::trigger_test::EVENT_TEMPLATE, window, cx)
        });
        Self {
            open: false,
            name: None,
            event,
            params: Vec::new(),
            inputs: Vec::new(),
            busy: false,
            started: None,
            out: None,
            err: None,
            event_err: None,
            select_open: None,
        }
    }

    /// 换掉这一层的全部草稿（切到别的触发器 / 关掉详情时）。
    ///
    /// 事件框与其他字段不同：文字是那个 `Entity` 自己的，这里不动（与以前 `reset_test`
    /// 一致 —— 换触发器后事件框里留着上一段不等于上一家的参数行，不误导）。
    fn reset(&mut self) {
        self.open = false;
        self.name = None;
        self.params.clear();
        self.inputs.clear();
        self.busy = false;
        self.started = None;
        self.out = None;
        self.err = None;
        self.event_err = None;
        self.select_open = None;
    }
}

pub(crate) struct State {
    pub client: Option<Arc<nous_engine::TriggerClient>>,
    pub data: Option<TriggerList>,
    pub loading: bool,
    pub error: Option<String>,
    /// `None` = 全部；`Some(cat)` = 类别；`Some(ARCHIVED)` = 归档视图。
    pub cat: Option<String>,
    pub status: StatusFilter,
    pub search: Entity<InputState>,
    pub layer: Layer,
    pub selected: Option<String>,
    pub code: CodeState,
    pub wizard: Wizard,
    pub confirm: Confirm,
    pub busy: Option<String>,
    /// 顺序请求飞着的那个（同一时刻只许一个，见 `commit_order`）。
    pub order_flying: Option<Vec<String>>,
    /// 飞着的时候又拖了一下：只记**最新**那一次，回包回来直接发它。
    pub order_next: Option<Vec<String>>,
    /// 拖拽时鼠标停在哪一行（画落点线用）。
    pub drop_target: Option<String>,
    /// 鼠标停在哪一行（露排序箭头用）。
    pub hover: Option<String>,
    pub cat_menu: Option<CatMenu>,
    pub cat_form: Option<CatForm>,
    pub cat_del: Option<String>,
    pub cat_pick: Option<CatPick>,
    /// 「已归档」里点开的那一条（右侧详情）。
    pub archived_detail: Option<String>,
    /// 有没保存的改动时，用户想切过去的那个文件（等一句确认）。
    pub pending_path: Option<String>,
    pub commit: Commit,
    pub conflict: Option<String>,
    /// Desk#37：详情页「发布历史 + 一键回滚」。整节可静默收起，不影响别的节。
    pub history: History,
    /// Desk#65：触发流水宽层（FireCounts 四格 + 六列真表格 + 点行展开 + since 翻页）。
    pub fires: crate::trigger_fires::Fires,
    /// Desk#40：试跑宽层（事件 / 参数 / 运行 / 结果）。
    pub test: Test,
    /// Desk#69：引用宽层的数据（反向清单 = combos 回包的投影，缓存到下一次清单刷新）。
    pub refs: crate::trigger_refs::Refs,
    /// 代码层那个 `Textarea` 的订阅（Desk#66 的防抖靠它）。
    /// 掉了就收不到 `InputEvent::Change`，校验永远不会被触发 —— 必须留字段。
    pub code_subs: Vec<Subscription>,
    pub scroll: ScrollHandle,
}

impl State {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜名字 / 说明 / 类别 / 参数 / 二进制"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("morning-review"));
        let summary = cx.new(|cx| {
            InputState::new(window, cx).placeholder("每天第一条会话时，按昨天的日志起一条复盘")
        });
        let category = cx.new(|cx| InputState::new(window, cx).placeholder("日常/复盘"));
        let code_text = cx.new(|cx| TextareaState::new(window, cx));
        let confirm_input = cx.new(|cx| InputState::new(window, cx).placeholder("手输名字"));
        Self {
            client: None,
            data: None,
            loading: false,
            error: None,
            cat: None,
            status: StatusFilter::All,
            search,
            layer: Layer::Main,
            selected: None,
            code: CodeState {
                name: None,
                files: vec![],
                path: None,
                text: code_text,
                etag: String::new(),
                base: String::new(),
                busy: false,
                publish: None,
                publish_error: None,
                notice: None,
                diff: false,
                preflight: false,
                probe: crate::trigger_refs::Probe::default(),
                publish_started: None,
                publish_elapsed: None,
                publish_busy: false,
                diff_open: std::collections::HashSet::new(),
                editing: false,
                check: crate::trigger_validate::Validate::new(),
            },
            wizard: Wizard {
                step: 1,
                name,
                summary,
                category,
                params: vec![],
                param_sel: 0,
                busy: false,
                err: None,
            },
            confirm: Confirm {
                open: false,
                name: String::new(),
                input: confirm_input,
                purge: false,
            },
            busy: None,
            order_flying: None,
            order_next: None,
            drop_target: None,
            hover: None,
            cat_menu: None,
            cat_form: None,
            cat_del: None,
            cat_pick: None,
            archived_detail: None,
            pending_path: None,
            commit: Commit::default(),
            conflict: None,
            history: History::new(),
            fires: crate::trigger_fires::Fires::new(),
            test: Test::new(window, cx),
            refs: crate::trigger_refs::Refs::new(),
            code_subs: Vec::new(),
            scroll: ScrollHandle::new(),
        }
    }

    fn current(&self) -> Option<&TriggerItem> {
        let name = self.selected.as_deref()?;
        self.data.as_ref()?.triggers.iter().find(|t| t.name == name)
    }

    fn dirty_count(&self) -> usize {
        self.data
            .as_ref()
            .map(|d| d.triggers.iter().filter(|t| t.dirty && t.tracked).count())
            .unwrap_or(0)
    }

    fn unpublished_count(&self) -> usize {
        self.data
            .as_ref()
            .map(|d| d.triggers.iter().filter(|t| !t.tracked).count())
            .unwrap_or(0)
    }
}

// ── 数据 ───────────────────────────────────────────────────────────────────

impl Desktop {
    /// `Desk#13` 返工：等票的写端点保持灰，判定与理由只走 `capability.rs`；
    /// 这里只负责不发请求、把服务端原文给人看。
    fn trigger_write_gate(&self, method: &'static str, path: &str) -> Option<String> {
        self.endpoint_disabled_reason(method, path)
    }
    /// 启动 / 重连时按 capabilities 决定是否拉触发器清单。
    pub(crate) fn load_triggers(&mut self, cx: &mut Context<Self>) {
        let cfg = self.conn.clone();
        let blocked = match self.feature_gate(Feature::Triggers) {
            Some(Gate::Enabled) => None,
            Some(Gate::Disabled { code, reason }) => {
                Some(crate::capability::disabled_text(code, &reason.message))
            }
            Some(Gate::DisabledText { code, message }) => {
                Some(crate::capability::disabled_text(code, &message))
            }
            Some(Gate::Unknown) | None => Some(crate::capability::disabled_text(
                nous_engine::ReasonCode::Unknown,
                "服务端未声明 triggers",
            )),
        };
        if let Some(message) = blocked {
            self.triggers.error = Some(message);
            cx.notify();
            return;
        }
        // token 跟聊天、置顶走同一条注入：少了它，配了 token 的机器上触发器永远回 401
        // （`坑.md` 100 —— 第三个自建 client 又漏了一次）。
        let token = self.conn.resolve_token();
        // 触发器 / fires / 工程面都是每库一份（Desk#106）：带库后走 scoped 路由，
        // `default` 仍走旧别名（旧引擎没有 scoped 路由）。
        let db = self.db.clone();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let client = match nous_engine::TriggerClient::with_token(
                cfg.host.as_str(),
                Duration::from_secs(30),
                token.as_deref(),
            ) {
                Ok(c) => Arc::new(match crate::db_scope::scoped(&db) {
                    Some(name) => c.with_db(name),
                    None => c,
                }),
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.triggers.error = Some(format!("触发器客户端建不起来：{e}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let loaded = {
                let c = client.clone();
                handle.spawn(async move { c.list().await }).await
            };
            let _ = this.update(cx, |this, cx| {
                this.triggers.client = Some(client);
                this.triggers.loading = false;
                match loaded {
                    Ok(Ok(data)) => {
                        this.triggers.data = Some(data);
                        this.triggers.error = None;
                        // 引用层的数据源（combos 回包）跟着清单一起换：卡片脚那个数、
                        // 反向清单都是拿它投影的。拉不到就降级，不阻塞清单。
                        this.triggers.refs.clear();
                        this.load_refs(cx);
                    }
                    Ok(Err(e)) => this.triggers.error = Some(format!("拉触发器失败：{e}")),
                    Err(e) => this.triggers.error = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn load_trigger_list(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && (self.triggers.loading || self.triggers.data.is_some()) {
            return;
        }
        let Some(client) = self.triggers.client.clone() else {
            return;
        };
        self.triggers.loading = true;
        self.triggers.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let res = handle.spawn(async move { client.list().await }).await;
            let _ = this.update(cx, |this, cx| {
                this.triggers.loading = false;
                match res {
                    Ok(Ok(data)) => {
                        this.triggers.data = Some(data);
                        this.triggers.error = None;
                        // 清单变了（发布 / 回滚 / 归档都走这里）：组合名单可能跟着变，重拉。
                        this.triggers.refs.clear();
                        this.load_refs(cx);
                    }
                    Ok(Err(e)) => this.triggers.error = Some(format!("拉触发器失败：{e}")),
                    Err(e) => this.triggers.error = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn notice(&mut self, text: impl Into<String>, bad: bool, cx: &mut Context<Self>) {
        let token = self.notice.show(text, if bad { crate::app::NoticeKind::Error } else { crate::app::NoticeKind::Info });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(4))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.notice.expire(token) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ── 层 / 选中 ──────────────────────────────────────────

    pub(crate) fn trigger_layer(&mut self, layer: Layer, cx: &mut Context<Self>) {
        self.triggers.layer = layer;
        if layer != Layer::Detail {
            self.triggers.confirm.open = false;
            // 关详情：历史这一节清干净（回滚飞着时不重置，见 `History::reset`）。
            self.triggers.history.reset();
        }
        cx.notify();
    }

    /// 验界面（`NOUS_DESKTOP_OPEN=triggers-*`）也走这里 —— 分发在
    /// `app.rs::Desktop::run_verify_hook`，不为截图再包一层薄壳。
    pub(crate) fn select_trigger(&mut self, name: &str, cx: &mut Context<Self>) {
        log::info!("触发器：选中 {name}");
        // 换了触发器：上一条的历史表不许挂在新触发器下面（`History::reset` 在回滚飞着时
        // 故意不动 —— 那时详情页也不该换人）。
        if self.triggers.selected.as_deref() != Some(name) {
            self.triggers.history.reset();
            // 流水也换人：上一条的账不许挂在新触发器下面。
            self.triggers.fires.reset();
            // 试跑的草稿也跟着换人：上一条的参数行 / 事件不能跑到这一条下面去。
            self.triggers.test.reset();
            if self.triggers.layer == Layer::Fires || self.triggers.layer == Layer::Test {
                self.triggers.layer = Layer::Detail;
            }
            if self.triggers.layer == Layer::Refs {
                self.triggers.layer = Layer::Detail;
            }
        }
        self.triggers.selected = Some(name.to_string());
        self.triggers.layer = Layer::Detail;
        self.load_trigger_history(name, cx);
        // 面板里那行「最近 14:32 · webhook:github · 成」得有一页账才画得出来：
        // 惰性拉一次（同一条拉过 / 拉失败都不再自动重试，与历史同一套规矩）。
        self.load_fires_preview(name, cx);
        // 引用那行概览与卡片脚都要 combos 名单（反向清单的数据源）：没拉过就拉一次。
        self.load_refs(cx);
        cx.notify();
    }

    // ── 发布历史 + 一键回滚（Desk#37）─────────────────────

    /// 惰性拉一次历史：详情页打开 / 切到这条时调。
    ///
    /// 拉不到就**静默收起这一节**（不灰整页）—— 历史是附加信息，没它照样能看参数和仓库。
    /// 但拉失败也记下名字，别每帧重试成风暴（`History::should_load`）。
    fn load_trigger_history(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.triggers.history.should_load(name) {
            return;
        }
        // 门控走同一个入口：模块没开就不发请求，这一节直接不画。
        if self.trigger_write_gate("GET", "/v1/trigger-projects/history").is_some() {
            return;
        }
        let Some(client) = self.triggers.client.clone() else {
            return;
        };
        self.triggers.history.begin_load(name);
        let wanted = name.to_string();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = wanted.clone();
            let res = handle.spawn(async move { client.history(&n).await }).await;
            let _ = this.update(cx, |this, cx| {
                // 回来晚了一步（人已经切到别的触发器）：丢掉，别写错表。
                if this.triggers.history.for_name.as_deref() != Some(wanted.as_str()) {
                    return;
                }
                match res {
                    Ok(Ok(data)) => this.triggers.history.loaded(&wanted, data),
                    // 404 / 网络都走这里：整节收起。原文只进日志 —— 详情页不因此变灰。
                    Ok(Err(e)) => {
                        log::info!("触发器历史拉不到（{wanted}）：{e}");
                        this.triggers.history.load_failed(&wanted);
                    }
                    Err(e) => {
                        log::info!("触发器历史任务挂了（{wanted}）：{e}");
                        this.triggers.history.load_failed(&wanted);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 点「确认回滚」：发 `POST .../rollback`（同步长请求，回包同 `publish`）。
    fn rollback_trigger(&mut self, cx: &mut Context<Self>) {
        // 门控拦了就别进 busy：确认屏留着，点一次给一次理由（notice）。
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/rollback") {
            self.notice(reason, true, cx);
            return;
        }
        let (Some(client), Some(name)) = (
            self.triggers.client.clone(),
            self.triggers.selected.clone(),
        ) else {
            return;
        };
        let Some(target) = self.triggers.history.target().map(|e| e.version) else {
            return;
        };
        self.triggers.history.start();
        let rid = rollback_request_id(&name, target);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = name.clone();
            let res = handle
                .spawn(async move { client.rollback(&n, target, &rid).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(out)) => {
                        this.triggers.history.finish();
                        let head = out.head.clone().unwrap_or_default();
                        let text = if !out.pushed {
                            format!(
                                "已回到 v{target} · {head}，但推送失败：{}",
                                out.push_error
                            )
                        } else {
                            format!("已回到 v{target} · {head}")
                        };
                        this.notice(text, !out.pushed, cx);
                        // 清单跟着变（当前版 / 徽标 / 仓库状态），历史重拉一次。
                        this.load_trigger_list(true, cx);
                        this.triggers.history.for_name = None;
                        this.load_trigger_history(&name, cx);
                    }
                    // 404（版本不存在）/ 409（正在发布）：**留在确认屏**贴引擎原文，
                    // 表和版本号都不动 —— 人还得在原地看着那句话决定下一步。
                    Ok(Err(e)) => this.triggers.history.fail(e.to_string()),
                    Err(e) => this.triggers.history.fail(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
        // 一秒一下，只为让「已用 12s」真的在走（引擎同步长请求，没有进度可拿）。
        cx.spawn(async move |this, cx| loop {
            smol::Timer::after(std::time::Duration::from_secs(1)).await;
            let alive = this
                .update(cx, |this, cx| {
                    if this.triggers.history.busy {
                        cx.notify();
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        })
        .detach();
    }

    /// 右键菜单的出口（`trigger_menu.rs` 只管长相，动作全在这儿落）。
    pub(crate) fn on_trigger_menu(
        &mut self,
        action: crate::trigger_menu::TriggerMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::trigger_menu::TriggerMenuAction as A;
        match action {
            A::Open { name } => self.select_trigger(&name, cx),
            A::Code { name } => self.open_code(&name, window, cx),
            A::ChangeCategory { name } => self.cat_pick_open(&name, window, cx),
            A::CopyName { name } => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.clone()));
                self.notice(format!("名字已复制：{name}"), false, cx);
            }
            A::Archive { name } => self.ask_archive(&name, window, cx),
        }
    }

    // ── 触发流水（Desk#65）：打开宽层 / 再拉更早 20 条 ─────────

    /// 详情面板打开时惰性拉一页：面板里那行概要要有账才画得出来。
    /// 同一条拉过 / 拉失败都不再自动重试（`Fires::should_load`），否则每帧一个请求。
    fn load_fires_preview(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.triggers.fires.should_load(name) {
            return;
        }
        if self
            .trigger_write_gate("GET", "/v1/triggers/{code}/fires")
            .is_some()
        {
            return;
        }
        self.triggers.fires.begin(name);
        cx.notify();
        self.load_trigger_fires(name, None, cx);
    }

    /// 详情头点「流水 ›」：先查门控（**只读不灰** —— 只读端点能打就开），再起第一页。
    pub(crate) fn open_fires(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("GET", "/v1/triggers/{code}/fires") {
            self.notice(reason, true, cx);
            return;
        }
        log::info!("触发器：打开流水层 {name}");
        // 同一条再打开：旧行留着、旧错清掉，拉回来再整表换（不让表先空一下）。
        if self.triggers.fires.should_load(name) {
            self.triggers.fires.begin(name);
        } else {
            self.triggers.fires.reload();
        }
        self.triggers.layer = Layer::Fires;
        cx.notify();
        self.load_trigger_fires(name, None, cx);
    }

    // ── 引用层（Desk#69）：拉组合名单 / 开宽层 ──────────────

    /// 拉一次组合名单（反向清单的唯一数据源）。**纯读**：不算状态、不缓存过滤结果。
    ///
    /// 老引擎 404 → 记错误、不自动重试（`Refs::should_load`）：引用层照开，只是画
    /// 「引用信息引擎没给」——不许把触发器页整块灰掉（票面验收 2）。
    fn load_refs(&mut self, cx: &mut Context<Self>) {
        if !self.triggers.refs.should_load() {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        self.triggers.refs.begin();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            // 组合只活在终极模板那一段（引擎的段白名单就一个值），与 Template 页同一个常量。
            let section = crate::templates::COMBO_SECTION;
            let res = handle.spawn(async move { engine.combos(section).await }).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(list)) => this.triggers.refs.loaded(list.combos),
                    // 404 / 网络都走这里：原文贴到层里，卡片脚与概览降级（不假装「没人用」）。
                    Ok(Err(e)) => {
                        log::info!("触发器引用：组合名单拉不到：{e}");
                        this.triggers.refs.failed(e.to_string());
                    }
                    Err(e) => this.triggers.refs.failed(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 层里那颗「重新拉一次」：清掉「拉过一轮」的印记，再拉。
    fn refs_retry(&mut self, cx: &mut Context<Self>) {
        self.triggers.refs.clear();
        cx.notify();
        self.load_refs(cx);
    }

    /// 详情头点「引用 ›」：开宽层 + 确保名单在（**不灰层** —— 拉不到就降级）。
    pub(crate) fn open_refs(&mut self, name: &str, cx: &mut Context<Self>) {
        log::info!("触发器：打开引用层 {name}");
        self.triggers.layer = Layer::Refs;
        self.load_refs(cx);
        cx.notify();
    }

    /// 再拉更早 20 条：游标是**已拉到的最旧那一行**的 `fire_at`（不是 offset）。
    fn load_more_fires(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.triggers.fires.name.clone() else { return };
        if !self.triggers.fires.begin_more() {
            return;
        }
        let cursor = self.triggers.fires.cursor();
        cx.notify();
        self.load_trigger_fires(&name, cursor, cx);
    }

    /// 拉一页账。`since = None` = 第一页（整表换掉）；`Some(at)` = 往后追加。
    ///
    /// 回包来晚了一步（人已经切到别的触发器 / 关层）就丢掉 —— 与历史那节同一条规矩。
    fn load_trigger_fires(&mut self, name: &str, since: Option<i64>, cx: &mut Context<Self>) {
        let Some(client) = self.triggers.client.clone() else { return };
        let wanted = name.to_string();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = wanted.clone();
            let res = handle
                .spawn(async move {
                    client
                        .fires(&n, crate::trigger_fires::PAGE, since)
                        .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 回来晚了一步（人已经切到别的触发器 / 关了层）：丢掉，别写错表。
                if this.triggers.fires.name.as_deref() != Some(wanted.as_str()) {
                    return;
                }
                match res {
                    Ok(Ok(page)) => this
                        .triggers
                        .fires
                        .absorb(page, crate::trigger_fires::now_ms()),
                    // 404 / 网络：原文贴出来（第一页就不画表，翻页则已有行留着）。
                    Ok(Err(e)) => {
                        log::info!("触发流水拉不到（{wanted}）：{e}");
                        this.triggers.fires.failed(e.to_string());
                    }
                    Err(e) => {
                        log::info!("触发流水任务挂了（{wanted}）：{e}");
                        this.triggers.fires.failed(format!("任务挂了：{e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── 试跑（Desk#40）：开宽层 / 跑一次 ────────────────────

    /// 详情头点「试跑 ›」：先查门控（等票 / 模块没开就不发请求），再把这条的参数
    /// 铺成取值行。事件文本不重置（改完再跑是这个层的主张）；参数行只在**清单声明变了**
    /// 的时候重铺（`trigger_test::same_shape`）—— 关一次层再打开，草稿不该丢。
    pub(crate) fn open_test(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/test") {
            self.notice(reason, true, cx);
            return;
        }
        log::info!("触发器：打开试跑层 {name}");
        let params = {
            let Some(item) = self.triggers.current() else { return };
            item.params.clone()
        };
        // 同一条触发器、清单声明也没动：**不重铺** —— 改过的取值与建好的输入框都留着
        // （关一次层再打开，草稿不该丢）；声明变了才重建，否则框和参数对不上号。
        let keep_draft = self.triggers.test.name.as_deref() == Some(name)
            && crate::trigger_test::same_shape(&self.triggers.test.params, &params);
        if !keep_draft {
            let rows = crate::trigger_test::rows(&params);
            let mut inputs: Vec<Option<Entity<InputState>>> = Vec::with_capacity(rows.len());
            for row in &rows {
                // `select` 行走下拉（点选项就定值），不开输入框。
                if row.kind == "select" {
                    inputs.push(None);
                    continue;
                }
                let hint: &'static str = if row.required { "必填" } else { "值" };
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
                input.update(cx, |s, cx| s.set_value(&row.value, window, cx));
                inputs.push(Some(input));
            }
            self.triggers.test.params = rows;
            self.triggers.test.inputs = inputs;
        }
        self.triggers.test.name = Some(name.to_string());
        self.triggers.test.open = true;
        self.triggers.test.busy = false;
        self.triggers.test.started = None;
        self.triggers.test.out = None;
        self.triggers.test.err = None;
        self.triggers.test.event_err = None;
        self.triggers.test.select_open = None;
        self.triggers.layer = Layer::Test;
        cx.notify();
    }

    /// 回详情。输入全留着（再点「试跑」还是那几行）—— 关一次不该丢一次草稿。
    fn close_test(&mut self, cx: &mut Context<Self>) {
        self.triggers.test.open = false;
        self.triggers.test.select_open = None;
        self.triggers.layer = Layer::Detail;
        cx.notify();
    }

    /// 跑一次。**同步长请求**（引擎那边真跑一遍产物、第一次可能还要编译），
    /// 所以走 `long` 通道、界面只转圈 + 「已用 Ns」，不装进度帧（与 publish / rollback 同规矩）。
    fn run_trigger_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.triggers.test.busy {
            return;
        }
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/test") {
            self.notice(reason, true, cx);
            return;
        }
        let (Some(client), Some(name)) = (
            self.triggers.client.clone(),
            self.triggers
                .test.name
                .clone()
                .or_else(|| self.triggers.selected.clone()),
        ) else {
            return;
        };
        // 事件：本地只问「这是不是一个 JSON 对象」——不合法的 JSON 根本发不出去。
        let event_text = self.triggers.test.event.read(cx).value().to_string();
        let event = match crate::trigger_test::parse_event(&event_text) {
            Ok(v) => {
                self.triggers.test.event_err = None;
                v
            }
            Err(message) => {
                self.triggers.test.event_err = Some(message);
                cx.notify();
                return;
            }
        };
        // 参数取值以输入框为准（行里的 `value` 只在开层时写过一次）。
        for (i, slot) in self.triggers.test.inputs.iter().enumerate() {
            let Some(input) = slot else { continue };
            let text = input.read(cx).value().to_string();
            if let Some(row) = self.triggers.test.params.get_mut(i) {
                row.value = text;
            }
        }
        let params = crate::trigger_test::params_json(&self.triggers.test.params);
        self.triggers.test.busy = true;
        self.triggers.test.started = Some(std::time::Instant::now());
        self.triggers.test.out = None;
        self.triggers.test.err = None;
        self.triggers.test.select_open = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let res = {
                let Some(handle) = crate::TOKIO.get().cloned() else { return };
                let n = name.clone();
                handle
                    .spawn(async move { client.test(&n, &event, &params).await })
                    .await
            };
            let _ = this.update_in(cx, |this, _, cx| {
                // 回来晚了一步（人已经关层 / 换了触发器）：丢掉，别把结果挂错人。
                if this.triggers.test.name.as_deref() != Some(name.as_str()) {
                    return;
                }
                this.triggers.test.busy = false;
                this.triggers.test.started = None;
                match res {
                    // `ok:false` 也走这条：那是**结果**，stderr / stdout 都在回包里。
                    Ok(Ok(out)) => this.triggers.test.out = Some(out),
                    // 404 / 409 / 网络：引擎原文照贴，不美化（404 当成功就是撒谎）。
                    Ok(Err(e)) => {
                        log::info!("试跑没跑成（{name}）：{e}");
                        this.triggers.test.err = Some(e.to_string());
                    }
                    Err(e) => {
                        log::info!("试跑任务挂了（{name}）：{e}");
                        this.triggers.test.err = Some(format!("任务挂了：{e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        // 一秒一下，只为让「已用 Ns」真的在走 —— 引擎一次跑完才回话，没有进度可拿。
        cx.spawn(async move |this, cx| loop {
            smol::Timer::after(std::time::Duration::from_secs(1)).await;
            let alive = this
                .update(cx, |this, cx| {
                    if this.triggers.test.busy {
                        cx.notify();
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        })
        .detach();
    }

    // ── 排序（拖拽 + ↑↓，落 `order.json`）─────────────────────

    /// 盘上那份顺序，也是屏幕上那份（引擎已经把 list 排好了）。
    fn current_trigger_order(&self) -> Vec<String> {
        self.triggers
            .data
            .as_ref()
            .map(|d| d.triggers.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default()
    }

    /// 就地把列表按 `order` 排好。表里没有的留在后面、保持原相对顺序（稳定排序）。
    ///
    /// 这是**乐观更新**：引擎那边一次写盘，远端连不上时要等一会儿 —— UI 不能等。
    fn apply_trigger_order_now(&mut self, order: &[String]) {
        let Some(data) = self.triggers.data.as_mut() else {
            return;
        };
        let at: std::collections::HashMap<&str, usize> =
            order.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
        data.triggers
            .sort_by_key(|t| at.get(t.name.as_str()).copied().unwrap_or(usize::MAX));
    }

    /// 落一次顺序：本地先排好给人看，后台再发。
    fn commit_trigger_order(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        if order.is_empty() {
            return;
        }
        self.apply_trigger_order_now(&order);
        cx.notify();

        // **同一时刻只许一个请求在飞。** 拖三下就发三个请求，它们并发出去时
        // 谁先落盘不定，最后那次未必最后写进去 —— 人就会看见「拖完是对的、刷新一下变回去」。
        if self.triggers.order_flying.is_some() {
            self.triggers.order_next = Some(order);
            return;
        }
        self.send_trigger_order(order, cx);
    }

    /// 真正发出去那一次。回来之后再看看队里有没有更晚的一次。
    fn send_trigger_order(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        let Some(client) = self.triggers.client.clone() else {
            self.notice("还没连上引擎", true, cx);
            return;
        };
        self.triggers.order_flying = Some(order.clone());
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let result = handle.spawn(async move { client.set_order(&order).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.triggers.order_flying = None;
                // 排队里还有更晚的一次：直接发它。别拿这次的回包盖回本地 ——
                // 它已经过时了，盖回去就成了「越拖越回去」。
                if let Some(next) = this.triggers.order_next.take() {
                    this.send_trigger_order(next, cx);
                    return;
                }
                match result {
                    Ok(Ok(done)) => {
                        // 盘上那份才是真相（引擎会滤掉已删除的名字）。空表别盖本地。
                        if !done.is_empty() {
                            this.apply_trigger_order_now(&done);
                        }
                        cx.notify();
                    }
                    Ok(Err(e)) => {
                        this.notice(format!("顺序没存下：{e}"), true, cx);
                        // 回滚到真相 —— 本地那次乐观排序是猜的。
                        this.load_trigger_list(true, cx);
                    }
                    Err(e) => this.notice(format!("顺序没存下：{e}"), true, cx),
                }
            });
        })
        .detach();
    }

    /// 上移 / 下移一格。`delta` 是 `-1` / `+1`。
    ///
    /// 拖拽的兜底：Wayland 上拖不进别的窗口、触控板手抖、或者干脆不知道能拖 ——
    /// 都得有条路能排。
    fn move_trigger(&mut self, name: &str, delta: isize, cx: &mut Context<Self>) {
        // 邻居按**屏幕上看得见的**那一列找，不是全量表 —— 筛着类别的时候，
        // 全量表里前一条可能根本不在这一档，换完了屏幕上一点变化都没有。
        let view: Vec<String> = self
            .filtered_triggers(cx)
            .into_iter()
            .map(|t| t.name)
            .collect();
        let Some(pos) = view.iter().position(|n| n == name) else {
            return;
        };
        let to = pos as isize + delta;
        if to < 0 || to >= view.len() as isize {
            return;
        }
        let target = view[to as usize].clone();
        if let Some(next) = crate::templates::reorder_move(&self.current_trigger_order(), name, &target) {
            self.commit_trigger_order(next, cx);
        }
    }

    /// 拖到某一行上松手：搬到那行的位置（插入式，不是交换）。
    fn drop_trigger_on(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        self.triggers.drop_target = None;
        match crate::templates::reorder_move(&self.current_trigger_order(), from, to) {
            Some(next) => self.commit_trigger_order(next, cx),
            None => cx.notify(),
        }
    }

    fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.triggers.layer = Layer::Main;
        self.triggers.history.reset();
        self.triggers.fires.reset();
        self.triggers.test.reset();
        cx.notify();
    }

    // ── 代码层 ─────────────────────────────────────────────

    pub(crate) fn open_code(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("GET", "/v1/trigger-projects/files") {
            self.notice(reason, true, cx);
            return;
        }
        log::info!("触发器：打开代码层 {name}");
        self.triggers.code.name = Some(name.to_string());
        self.triggers.code.files.clear();
        self.triggers.code.path = None;
        self.triggers.code.publish = None;
        self.triggers.code.publish_error = None;
        self.triggers.code.publish_busy = false;
        self.triggers.code.notice = None;
        self.triggers.code.base.clear();
        self.triggers.code.preflight = false;
        // 换了项目：上一次的「会弄坏谁」不许挂在新项目下面。
        self.triggers.code.probe = crate::trigger_refs::Probe::default();
        self.triggers.code.diff_open.clear();
        self.triggers.pending_path = None;
        // 换了一个触发器：上一份清单的红行一行也不带过去。
        self.triggers.code.check = crate::trigger_validate::Validate::new();
        self.triggers.layer = Layer::Code;
        // 编辑框的订阅只建一次（掉了就再也收不到打字，校验永远不会被触发）。
        if self.triggers.code_subs.is_empty() {
            let sub = cx.subscribe_in(&self.triggers.code.text, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.debounce_validate(cx);
                }
            });
            self.triggers.code_subs.push(sub);
        }
        cx.notify();
        let Some(client) = self.triggers.client.clone() else { return };
        let name = name.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = name.clone();
            let res = handle.spawn(async move { client.files(&n).await }).await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(Ok(files)) => {
                    this.triggers.code.files = files.files;
                    let first = this.triggers.code.files.first().map(|f| f.path.clone());
                    if let Some(path) = first {
                        this.open_trigger_file(&name, &path, window, cx);
                    }
                }
                Ok(Err(e)) => {
                    this.triggers.code.notice = Some((format!("读文件列表失败：{e}"), true));
                    cx.notify();
                }
                Err(e) => {
                    this.triggers.code.notice = Some((format!("任务挂了：{e}"), true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_trigger_file(
        &mut self,
        name: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = self.trigger_write_gate("GET", "/v1/trigger-projects/file") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else { return };
        // 编辑框里有没保存的东西、而且不是同一个文件 —— 切过去就没了，先问一句。
        let unsaved = self.triggers.code.editing
            && self.triggers.code.path.as_deref() != Some(path)
            && self.triggers.code.text.read(cx).value() != self.triggers.code.base;
        if unsaved {
            self.triggers.pending_path = Some(path.to_string());
            cx.notify();
            return;
        }
        let name = name.to_string();
        let path = path.to_string();
        self.triggers.code.path = Some(path.clone());
        // 切文件：上一份清单的红行 / 计数不许留到下一个文件上。
        self.triggers.code.check.reset_for(Some(&path));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (n, p) = (name.clone(), path.clone());
            let res = handle.spawn(async move { client.file(&n, &p).await }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(Ok(file)) => {
                        this.triggers.code.text.update(cx, |state, cx| {
                            state.set_value(&file.text, window, cx);
                        });
                        this.triggers.code.etag = file.etag;
                        this.triggers.code.base = file.base.unwrap_or_default();
                        this.triggers.code.diff_open.clear();
                        this.triggers.code.path = Some(file.path.clone());
                        this.triggers.code.notice = None;
                        // 新读进来的这份是干净原文：校验状态从它重新算（不带着旧红行）。
                        this.triggers.code.check.reset_for(Some(&file.path));
                        // 已经是编辑态（验界面入口直接落进来）：文件到了就先校验一次。
                        if this.triggers.code.editing {
                            this.debounce_validate(cx);
                        }
                    }
                    Ok(Err(e)) => {
                        this.triggers.code.notice = Some((format!("读文件失败：{e}"), true));
                    }
                    Err(e) => {
                        this.triggers.code.notice = Some((format!("任务挂了：{e}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_trigger_file(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("PUT", "/v1/trigger-projects/file") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(path) = self.triggers.code.path.clone() else { return };
        let text = self.triggers.code.text.read(cx).value().to_string();
        // 1. 已知坏清单：**不发 PUT**。这就是这个功能的全部价值 —— 保存前就知道坏。
        if let Some(message) = self.triggers.code.check.block_save(Some(&path)) {
            self.triggers.code.notice = Some((message.clone(), true));
            self.notice(message, true, cx);
            return;
        }
        // 2. 还没校验过这份原文：保存前**强制等一次**结果，再决定发不发 PUT。
        //    刚校验过的同一份原文不再打一次（`needs_check`）；老内核上直接跳过去。
        if path == crate::trigger_validate::MANIFEST
            && self.triggers.code.check.needs_check(&text)
            && self.validate_available()
        {
            self.save_after_validate(force, text, 0, window, cx);
            return;
        }
        self.do_save_trigger_file(force, window, cx);
    }

    /// 保存前那一趟强制校验：回包绿了才发 PUT，红了就拦下并说清楚。
    ///
    /// 失败口径跟防抖那条一致：404/405 = 老内核（降级、照常保存）；别的错也不拦保存 ——
    /// 校验没回话不该让人存不了文件。
    /// `round` 是「人一边等一边还在打字」的兜底次数：回包对不上现在的原文时，
    /// 拿最新那份再校验一次（最多 2 轮），而不是拿旧答案放行或干脆不保存。
    fn save_after_validate(
        &mut self,
        force: bool,
        draft: String,
        round: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(client), Some(name)) = (
            self.triggers.client.clone(),
            self.triggers.code.name.clone(),
        ) else {
            return;
        };
        self.triggers.code.check.start(&draft);
        self.triggers.code.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (n, d) = (name.clone(), draft.clone());
            let res = handle
                .spawn(async move {
                    let manifest = serde_json::Value::String(d);
                    client.validate(&n, &manifest).await
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.triggers.code.busy = false;
                match res {
                    Ok(Ok(got)) => {
                        let current = this.triggers.code.text.read(cx).value().to_string();
                        let landed = this.triggers.code.check.loaded(
                            &draft,
                            &current,
                            std::time::Instant::now(),
                            got,
                        );
                        this.schedule_ok_expiry(cx);
                        // 等结果的时候人又改了：这份答案对不上现在的原文，
                        // 拿最新那份再校验一次（别拿旧答案放行）。
                        if !landed && round < 2 {
                            this.triggers.code.busy = false;
                            this.save_after_validate(force, current, round + 1, window, cx);
                            return;
                        }
                        if let Some(message) = this
                            .triggers
                            .code
                            .check
                            .block_save(this.triggers.code.path.as_deref())
                        {
                            this.triggers.code.notice = Some((message.clone(), true));
                            this.notice(message, true, cx);
                            cx.notify();
                            return;
                        }
                    }
                    Ok(Err(EngineError::Engine { status: 404, .. }))
                    | Ok(Err(EngineError::Engine { status: 405, .. })) => {
                        log::info!("触发器：这台引擎没有 validate，保存前那次校验跳过");
                        this.triggers.code.check.degraded();
                    }
                    Ok(Err(e)) => {
                        log::warn!("保存前的清单校验没回话：{e}");
                        this.triggers.code.check.retry_later();
                    }
                    Err(e) => {
                        log::warn!("保存前的清单校验任务挂了：{e}");
                        this.triggers.code.check.retry_later();
                    }
                }
                cx.notify();
                this.do_save_trigger_file(force, window, cx);
            });
        })
        .detach();
    }

    fn do_save_trigger_file(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(client), Some(name), Some(path)) = (
            self.triggers.client.clone(),
            self.triggers.code.name.clone(),
            self.triggers.code.path.clone(),
        ) else {
            return;
        };
        let text = self.triggers.code.text.read(cx).value().to_string();
        let etag = self.triggers.code.etag.clone();
        self.triggers.code.busy = true;
        self.triggers.code.notice = None;
        self.triggers.conflict = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (n, p, t) = (name.clone(), path.clone(), text.clone());
            let res = handle
                .spawn(async move {
                    // 覆盖：先拿最新 etag 当 base，服务端的并发闸才会放行。
                    let base = if force {
                        match client.file(&n, &p).await {
                            Ok(f) => f.etag,
                            Err(e) => return Err(e),
                        }
                    } else {
                        etag
                    };
                    client.save(&n, &p, &t, &base).await
                })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                this.triggers.code.busy = false;
                match res {
                    Ok(Ok(v)) => {
                        if let Some(new_etag) = v.get("etag").and_then(|e| e.as_str()) {
                            this.triggers.code.etag = new_etag.to_string();
                        }
                        this.triggers.code.notice = Some(("已保存到磁盘 · 还没提交".into(), false));
                        this.triggers.code.editing = false;
                        this.triggers.conflict = None;
                    }
                    Ok(Err(EngineError::Engine { status: 409, message, .. })) => {
                        this.triggers.conflict = Some(message);
                    }
                    Ok(Err(e)) => {
                        this.triggers.code.notice = Some((format!("保存失败：{e}"), true));
                    }
                    Err(e) => {
                        this.triggers.code.notice = Some((format!("任务挂了：{e}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 点「发布…」那一刻先问引擎一句「这次改动会弄坏谁」。
    ///
    /// 端点：`GET /v1/trigger-projects/{name}/preflight`（Nous#117），名字是**路径段**。
    /// 回包三态：`affected: [...]` = 已判；`affected: null` = 引擎判不了（组合名单没装配）；
    /// 求不到 / 老内核 404 → 静默跳过那一节，**照常发布**（发布本身不依赖它）。
    fn ask_preflight(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(name)) = (
            self.triggers.client.clone(),
            self.triggers.code.name.clone(),
        ) else {
            return;
        };
        self.triggers.code.probe = crate::trigger_refs::Probe::default();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let asked = name.clone();
            let res = handle
                .spawn(async move { client.preflight(&asked).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 回来晚了一步（已换了项目 / 关了代码层）：丢掉，别写错项目。
                if this.triggers.code.name.as_deref() != Some(name.as_str()) {
                    return;
                }
                this.triggers.code.probe = match res {
                    Ok(Ok(pf)) => match pf.affected {
                        Some(rows) => crate::trigger_refs::Probe::Known(rows),
                        // `null` 是「引擎判不了」，不是「没人坏」——渲染层分开说。
                        None => crate::trigger_refs::Probe::Unknown,
                    },
                    // 404（老内核）/ 网络：静默跳过这一节，发布照常。
                    Ok(Err(e)) => {
                        log::info!("发布前问话没拿到（{name}）：{e}");
                        crate::trigger_refs::Probe::Absent
                    }
                    Err(e) => {
                        log::info!("发布前问话任务挂了（{name}）：{e}");
                        crate::trigger_refs::Probe::Absent
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn publish_trigger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_publish(None, window, cx);
    }

    /// 真正开跑的那一半。`resume = Some(out)` = 上一趟跑完了、这次只是「接着看结果」：
    /// 把那份回执当成答案（包括 `affected`），不再打第二次 HTTP。
    ///
    /// 为什么要这条：409（正在发布）时上一趟还在跑，UI 已经提前把 `busy` 放下了；
    /// 人再点一下发布应该看到**上一趟的结果**，而不是又碰一次 409。
    fn start_publish(
        &mut self,
        resume: Option<TriggerPublish>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/publish") {
            self.notice(reason, true, cx);
            return;
        }
        let (Some(client), Some(name)) = (
            self.triggers.client.clone(),
            self.triggers
                .code
                .name
                .clone()
                .or_else(|| self.triggers.selected.clone()),
        ) else {
            return;
        };
        // 规则 3 的锚点：**开始那一刻**人在不在看。中途切回来的不算 ——
        // 他回来时 notice 已经在屏幕上了，再弹一条就是双份。
        //
        // `Window::is_window_active()` 就是 `WindowHandle::is_active()` 底下读的那个
        // `active` 标志（gpui-pre `window.rs:3194` / `:7744`），手上已经有窗口，
        // 不必再回查一次 handle。
        let started_in_background = !window.is_window_active();
        let notice_name = name.clone();
        self.triggers.code.busy = true;
        self.triggers.code.preflight = false;
        self.triggers.code.publish_started = Some(std::time::Instant::now());
        self.triggers.code.publish_elapsed = None;
        self.triggers.code.publish = None;
        self.triggers.code.publish_error = None;
        self.triggers.code.publish_busy = false;
        self.triggers.code.notice = Some(("发布中：cargo check → build → index → commit → push".into(), false));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let res = match resume {
                Some(out) => Ok(Ok(out)),
                None => {
                    let Some(handle) = crate::TOKIO.get().cloned() else { return };
                    let n = name.clone();
                    handle.spawn(async move { client.publish(&n).await }).await
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.triggers.code.busy = false;
                this.triggers.code.publish_elapsed = this
                    .triggers
                    .code
                    .publish_started
                    .take()
                    .map(|s| s.elapsed().as_secs());
                // 通知的三条规则全在 `notifier::publish_notice` 里判（纯函数，好测）。
                // 这里只负责把「开始时在不在前台 / 现在在不在前台 / 用了多久」量给它。
                let facts = crate::notifier::Facts {
                    started_in_background,
                    active_now: window.is_window_active(),
                    elapsed_secs: this.triggers.code.publish_elapsed,
                };
                let mut outcome = None;
                match res {
                    Ok(Ok(out)) => {
                        if !out.pushed && out.committed {
                            this.triggers.code.publish_error = Some(format!(
                                "本地已提交，但推送失败：{}（点发布再试一次）",
                                out.push_error
                            ));
                            // 推送失败也是「这一趟没成」：人不在场时同样得知道。
                            outcome = Some(crate::notifier::Outcome::Failed(out.push_error.clone()));
                        } else if !out.committed {
                            this.triggers.code.notice = Some(("没有待提交的改动".into(), false));
                        }
                        this.triggers.code.notice = Some((
                            format!(
                                "发布完成 · {} · {}",
                                out.head.clone().unwrap_or_default(),
                                if out.pushed { "已推送" } else { "未推送" }
                            ),
                            !out.pushed,
                        ));
                        if outcome.is_none() {
                            outcome = Some(crate::notifier::Outcome::Published {
                                head: out.head.clone(),
                            });
                        }
                        this.triggers.code.publish = Some(out);
                    }
                    Ok(Err(e)) => {
                        // 409（Nous#109 的 busy 锁）= 「正在发布，等这一趟跑完」——
                        // 人要做的事就是等，不是修，所以不进红错栏（Desk#41）。
                        // **也不是失败**，所以不出通知。
                        if let Some(busy) = publish_busy_text(&e) {
                            this.triggers.code.publish_busy = true;
                            this.triggers.code.notice = Some((busy, false));
                        } else {
                            let original = crate::notifier::engine_original(&e);
                            this.triggers.code.publish_error = Some(format!("发布失败：{e}"));
                            outcome = Some(crate::notifier::Outcome::Failed(original));
                        }
                    }
                    Err(e) => {
                        this.triggers.code.publish_error = Some(format!("任务挂了：{e}"));
                        outcome = Some(crate::notifier::Outcome::Failed(e.to_string()));
                    }
                }
                if let Some(outcome) = outcome {
                    crate::notifier::deliver(crate::notifier::publish_notice(
                        &notice_name,
                        outcome,
                        facts,
                    ));
                }
                cx.notify();
            });
        })
        .detach();
        // 一秒一下，只为让「已用 37s」真的在走 —— 引擎是同步长请求，没有进度可拿。
        cx.spawn(async move |this, cx| loop {
            smol::Timer::after(std::time::Duration::from_secs(1)).await;
            let alive = this
                .update(cx, |this, cx| {
                    if this.triggers.code.busy {
                        cx.notify();
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        })
        .detach();
        self.load_trigger_list(true, cx);
    }

    // ── 归档 / 同步 ────────────────────────────────────────

    // ── 右键菜单 / 冲突 / 键盘 ─────────────────────────────

    pub(crate) fn trigger_conflict_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(message) = self.triggers.conflict.as_ref() else {
            return div().into_any_element();
        };
        let message = message.clone();
        let name = self.triggers.code.name.clone();
        let path = self.triggers.code.path.clone();
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(t().p.scrim))
            .child(
                div()
                    .w(t().d(430.))
                    .p(t().d(18.))
                    .rounded(t().r(9.))
                    .bg(rgb(t().p.overlay))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(t().fs(13.))
                            .text_color(rgb(t().p.text))
                            .child("文件被改过了"),
                    )
                    .child(
                        div()
                            .mt(t().d(8.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(message),
                    )
                    .child(
                        div()
                            .mt(t().d(6.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child("你的改动还在编辑框里。重新加载会丢掉它。"),
                    )
                    .child(
                        div()
                            .mt(t().d(14.))
                            .flex()
                            .justify_end()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("tc-reload")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.triggers.conflict = None;
                                        if let (Some(n), Some(p)) = (name.clone(), path.clone()) {
                                            this.open_trigger_file(&n, &p, window, cx);
                                        } else {
                                            cx.notify();
                                        }
                                    }))
                                    .child("重新加载"),
                            )
                            .child(
                                div()
                                    .id("tc-force")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .bg(rgb(t().p.accent))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.on_accent))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.triggers.conflict = None;
                                        this.save_trigger_file(true, window, cx);
                                    }))
                                    .child("用我的覆盖"),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn trigger_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let _ = window;
        if key == "escape" {
            if self.triggers.archived_detail.is_some() {
                self.triggers.archived_detail = None;
                cx.notify();
                return true;
            }
            if self.triggers.cat_pick.is_some() {
                self.triggers.cat_pick = None;
                cx.notify();
                return true;
            }
            if self.triggers.cat_form.is_some() || self.triggers.cat_del.is_some() {
                self.triggers.cat_form = None;
                self.triggers.cat_del = None;
                cx.notify();
                return true;
            }
            if self.triggers.cat_menu.is_some() {
                self.triggers.cat_menu = None;
                cx.notify();
                return true;
            }
            if self.triggers.conflict.is_some() {
                self.triggers.conflict = None;
                cx.notify();
                return true;
            }
        }
        match self.triggers.layer {
            Layer::Main => match key {
                "up" | "down" => {
                    let items = self.filtered_triggers(cx);
                    if items.is_empty() {
                        return false;
                    }
                    let step = if key == "down" { 1 } else { -1 };
                    let cur = self
                        .triggers
                        .selected
                        .as_ref()
                        .and_then(|s| items.iter().position(|i| &i.name == s))
                        .map(|i| i as isize)
                        .unwrap_or(if step > 0 { -1 } else { 0 });
                    let next = (cur + step).clamp(0, items.len() as isize - 1);
                    self.triggers.selected = Some(items[next as usize].name.clone());
                    cx.notify();
                    true
                }
                "enter" => {
                    if let Some(name) = self.triggers.selected.clone() {
                        self.select_trigger(&name, cx);
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            },
            Layer::Detail => {
                if key == "escape" {
                    // 确认屏开着时 Esc 先取消它（跟「取消」按钮同一条路），
                    // 而不是把整个详情页关掉 —— 那颗按钮离手很近，Esc 也该是。
                    if self.triggers.history.confirm {
                        self.triggers.history.cancel();
                    } else {
                        self.triggers.layer = Layer::Main;
                        self.triggers.history.reset();
                    }
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            Layer::Code => {
                if key == "escape" {
                    if self.triggers.code.editing {
                        self.triggers.code.editing = false;
                    } else {
                        self.triggers.layer = Layer::Detail;
                    }
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            Layer::Fires => {
                if key == "escape" {
                    self.triggers.layer = Layer::Detail;
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            Layer::Test => {
                if key == "escape" {
                    // 先收下拉（它也是「一层」），再退层 —— 与右键菜单同一条手感。
                    if self.triggers.test.select_open.take().is_some() {
                        cx.notify();
                    } else {
                        self.close_test(cx);
                    }
                    true
                } else {
                    false
                }
            }
            Layer::Refs => {
                if key == "escape" {
                    self.triggers.layer = Layer::Detail;
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            Layer::Wizard => {
                if key == "escape" {
                    self.triggers.layer = Layer::Main;
                    cx.notify();
                    true
                } else {
                    false
                }
            }
        }
    }

    pub(crate) fn trigger_ctrl(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "s" if self.triggers.layer == Layer::Code && self.triggers.code.editing => {
                self.save_trigger_file(false, window, cx);
                true
            }
            "p" if matches!(self.triggers.layer, Layer::Code | Layer::Detail) => {
                self.publish_trigger(window, cx);
                true
            }
            _ => false,
        }
    }

    // ── 类别树可写（右键 → 新建子类 / 改名 / 删除）──────────

    /// 这个词底下挂了多少条（含子类），用来在删除确认里说影响面。
    fn cat_impact(&self, label: &str) -> (usize, Vec<String>) {
        let prefix = format!("{label}/");
        let mut n = 0;
        let mut names = vec![];
        if let Some(d) = self.triggers.data.as_ref() {
            for t in &d.triggers {
                if t.category.iter().any(|c| c == label || c.starts_with(&prefix)) {
                    n += 1;
                    if names.len() < 4 {
                        names.push(t.name.clone());
                    }
                }
            }
        }
        (n, names)
    }

    fn cat_open_form(
        &mut self,
        rename: bool,
        parent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let init = if rename {
            parent.to_string()
        } else {
            format!("{parent}/")
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("类别名"));
        input.update(cx, |s, cx| s.set_value(&init, window, cx));
        self.triggers.cat_menu = None;
        self.triggers.cat_form = Some(CatForm {
            rename,
            label: parent.to_string(),
            input,
            err: None,
        });
        cx.notify();
    }

    /// 词表操作走一趟，回来就地换清单 + 类别树，不用整页重载。
    fn cat_apply(
        &mut self,
        op: &'static str,
        name: String,
        to: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/categories") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else {
            return;
        };
        self.triggers.cat_menu = None;
        self.triggers.cat_del = None;
        self.triggers.cat_form = None;
        self.triggers.commit.err = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (n, t) = (name.clone(), to.clone());
            let res = handle
                .spawn(async move { client.edit_vocab(op, &n, t.as_deref()).await })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                match res {
                    Ok(Ok(c)) => {
                        if let Some(d) = this.triggers.data.as_mut() {
                            d.triggers = c.catalog;
                            d.categories = c.categories;
                        }
                        let what = match op {
                            "rename" => format!("改名「{name}」→「{}」", to.clone().unwrap_or_default()),
                            "remove" => format!("删除「{name}」"),
                            _ => format!("新建「{name}」"),
                        };
                        this.triggers.cat = match op {
                            "remove" => None,
                            "rename" => to.clone(),
                            _ => Some(name.clone()),
                        };
                        let c = &mut this.triggers.commit;
                        c.pending += 1;
                        c.what = what;
                        c.done = false;
                    }
                    Ok(Err(e)) => this.triggers.commit.err = Some(e.to_string()),
                    Err(e) => this.triggers.commit.err = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 把攒下的类别改动提交并推送（`POST /v1/trigger-projects/sync`）。
    fn cat_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/categories") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else {
            return;
        };
        self.triggers.commit.busy = true;
        self.triggers.commit.err = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.sync().await }).await;
            let _ = this.update_in(cx, |this, _window, cx| {
                let c = &mut this.triggers.commit;
                c.busy = false;
                match res {
                    Ok(Ok(m)) => {
                        if m.pushed || !m.push_error.is_empty() {
                            if m.push_error.is_empty() {
                                c.pending = 0;
                                c.done = true;
                                c.err = None;
                            } else {
                                c.err = Some(format!("本地已提交，推送失败：{}", m.push_error));
                            }
                        } else {
                            c.pending = 0;
                            c.done = true;
                        }
                    }
                    Ok(Err(e)) => c.err = Some(e.to_string()),
                    Err(e) => c.err = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── 详情页「类别」分配（勾选这个触发器挂哪几类）──────────

    fn cat_pick_open(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.triggers.iter().find(|t| t.name == name))
            .map(|t| t.category.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("新类别，如 工程/巡检"));
        self.triggers.cat_pick = Some(CatPick {
            name: name.to_string(),
            draft,
            input,
            busy: false,
            err: None,
        });
        cx.notify();
    }

    /// 保存后引擎回的是新的清单 + 新的类别树，就地换掉，不用整页重载。
    fn cat_pick_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/category") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(pick) = self.triggers.cat_pick.as_mut() else {
            return;
        };
        if pick.busy {
            return;
        }
        let Some(client) = self.triggers.client.clone() else {
            return;
        };
        let name = pick.name.clone();
        let mut cats: Vec<String> = pick.draft.clone();
        cats.sort();
        cats.dedup();
        pick.busy = true;
        pick.err = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (n, c) = (name.clone(), cats.clone());
            let res = handle
                .spawn(async move { client.set_category(&n, &c).await })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                match res {
                    Ok(Ok(catalog)) => {
                        if let Some(d) = this.triggers.data.as_mut() {
                            d.triggers = catalog.catalog;
                            d.categories = catalog.categories;
                        }
                        this.triggers.cat_pick = None;
                        let c = &mut this.triggers.commit;
                        c.pending += 1;
                        c.what = if cats.is_empty() {
                            format!("「{name}」→ 未分类")
                        } else {
                            format!("「{name}」→ {}", cats.join(" / "))
                        };
                        c.done = false;
                    }
                    Ok(Err(e)) => {
                        if let Some(p) = this.triggers.cat_pick.as_mut() {
                            p.busy = false;
                            p.err = Some(e.to_string());
                        }
                    }
                    Err(e) => {
                        if let Some(p) = this.triggers.cat_pick.as_mut() {
                            p.busy = false;
                            p.err = Some(e.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cat_pick_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(pick) = self.triggers.cat_pick.as_ref() else {
            return div().into_any_element();
        };
        let name = pick.name.clone();
        let draft = pick.draft.clone();
        let busy = pick.busy;
        let vocab: Vec<String> = pick_vocab(
            &self
                .triggers
                .data
                .as_ref()
                .map(|d| d.categories.clone())
                .unwrap_or_default(),
            &draft,
        );

        let toggle = |cat: String, on: bool| {
            let label = cat.clone();
            div()
                .id(ElementId::Name(format!("cp-{cat}").into()))
                .flex()
                .items_center()
                .gap(t().d(7.))
                .px(t().d(6.))
                .h(t().d(26.))
                .rounded(t().r(4.))
                .cursor_pointer()
                .hover(|h| h.bg(rgb(t().p.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(p) = this.triggers.cat_pick.as_mut() {
                        if on {
                            p.draft.retain(|c| c != &cat);
                        } else if !p.draft.iter().any(|c| c == &cat) {
                            p.draft.push(cat.clone());
                        }
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(t().d(13.))
                        .rounded(t().r(3.))
                        .border(t().d(1.))
                        .border_color(rgb(if on { t().p.accent } else { t().p.line }))
                        .bg(rgb(if on { t().p.accent } else { t().p.panel }))
                        .when(on, |el| {
                            el.child(
                                div()
                                    .text_size(t().fs(9.))
                                    .text_color(rgb(t().p.on_accent))
                                    .child("✓"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.text_2))
                        .child(label),
                )
        };

        let rows: Vec<AnyElement> = vocab
            .iter()
            .map(|c| {
                let on = draft.iter().any(|d| d == c);
                let indent = c.matches('/').count() as f32 * 14.0;
                div()
                    .pl(t().d(indent))
                    .child(toggle(c.clone(), on))
                    .into_any_element()
            })
            .collect();

        div()
            .id("cat-pick-scrim")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(t().p.scrim))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.triggers.cat_pick = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("cat-pick-dialog")
                    .w(t().d(360.))
                    .p(t().d(18.))
                    .rounded(t().r(9.))
                    .bg(rgb(t().p.overlay))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .flex()
                    .flex_col()
                    .on_click(|_: &ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .text_size(t().fs(13.))
                            .text_color(rgb(t().p.text))
                            .child(format!("分配类别 · {name}")),
                    )
                    .child(
                        div()
                            .mt(t().d(4.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child("勾几个就挂几个；一个都不勾 = 未分类。父类别不会自动带上。"),
                    )
                    .child(
                        div()
                            .id("cat-pick-list")
                            .mt(t().d(10.))
                            .max_h(t().d(260.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(t().d(1.))
                            .children(rows)
                            .child(
                                div()
                                    .id("cp-none")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(7.))
                                    .px(t().d(6.))
                                    .h(t().d(26.))
                                    .rounded(t().r(4.))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(p) = this.triggers.cat_pick.as_mut() {
                                            p.draft.clear();
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(t().d(13.))
                                            .rounded(t().r(3.))
                                            .border(t().d(1.))
                                            .border_color(rgb(if draft.is_empty() {
                                                t().p.accent
                                            } else {
                                                t().p.line
                                            }))
                                            .bg(rgb(if draft.is_empty() {
                                                t().p.accent
                                            } else {
                                                t().p.panel
                                            }))
                                            .when(draft.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .text_size(t().fs(9.))
                                                        .text_color(rgb(t().p.on_accent))
                                                        .child("✓"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.text_2))
                                            .child("未分类"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .mt(t().d(10.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(t().d(6.))
                            .child(div().flex_1().h(t().d(29.)).child(Input::new(&pick.input)))
                            .child(
                                div()
                                    .id("cp-add")
                                    .px(t().d(10.))
                                    .h(t().d(29.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(5.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let Some(v) = this
                                            .triggers
                                            .cat_pick
                                            .as_ref()
                                            .map(|p| p.input.read(cx).value().trim().to_string())
                                        else {
                                            return;
                                        };
                                        if v.is_empty() || v.ends_with('/') || v.starts_with('/') {
                                            if let Some(p) = this.triggers.cat_pick.as_mut() {
                                                p.err = Some("类别路径不能为空，也不能以 / 开头或结尾".into());
                                            }
                                            cx.notify();
                                            return;
                                        }
                                        if let Some(p) = this.triggers.cat_pick.as_mut() {
                                            if !p.draft.iter().any(|c| c == &v) {
                                                p.draft.push(v);
                                            }
                                            p.err = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("加为类别"),
                            ),
                    )
                    .when_some(
                        self.triggers.cat_pick.as_ref().and_then(|p| p.err.clone()),
                        |el, err| {
                            el.child(
                                div()
                                    .mt(t().d(7.))
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.danger))
                                    .child(err),
                            )
                        },
                    )
                    .child(
                        div()
                            .mt(t().d(14.))
                            .flex()
                            .justify_end()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("cp-cancel")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.triggers.cat_pick = None;
                                        cx.notify();
                                    }))
                                    .child("取消"),
                            )
                            .child(
                                div()
                                    .id("cp-save")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .bg(rgb(if busy { t().p.disabled } else { t().p.accent }))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.on_accent))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cat_pick_save(window, cx);
                                    }))
                                    .child(if busy { "保存中…" } else { "保存" }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn cat_menu_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.triggers.cat_menu.as_ref() else {
            return div().into_any_element();
        };
        let (x, y) = (menu.x, menu.y);
        let label = menu.label.clone();
        let a = label.clone();
        let b = label.clone();
        let c = label.clone();
        let row = |id: &'static str, text: &str, danger: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .px(t().d(10.))
                .h(t().d(28.))
                .rounded(t().r(5.))
                .text_size(t().fs(11.))
                .text_color(rgb(if danger { t().p.danger } else { t().p.text }))
                .cursor_pointer()
                .hover(|h| h.bg(rgb(t().p.hover)))
                .child(text.to_string())
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                            this.triggers.cat_menu = None;
                            cx.notify();
                        }),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(t().d(168.))
                    .flex()
                    .flex_col()
                    .p(t().d(4.))
                    .rounded(t().r(7.))
                    .bg(rgb(t().p.overlay))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .child(row("cm-new", "新建子类…", false).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.cat_open_form(false, &a, window, cx);
                        }),
                    ))
                    .child(row("cm-rename", "改名…", false).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.cat_open_form(true, &b, window, cx);
                        }),
                    ))
                    .child(
                        div()
                            .h(t().d(1.))
                            .mx(t().d(6.))
                            .my(t().d(4.))
                            .bg(rgb(t().p.line_soft)),
                    )
                    .child(row("cm-del", "删除类别…", true).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.triggers.cat_menu = None;
                            this.triggers.cat_del = Some(c.clone());
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    pub(crate) fn cat_form_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.triggers.cat_form.as_ref() else {
            return div().into_any_element();
        };
        let rename = form.rename;
        let label = form.label.clone();
        let (n, names) = self.cat_impact(&label);
        let title = if rename {
            format!("改名「{label}」")
        } else {
            format!("在「{label}」下新建子类")
        };
        let desc = if rename {
            format!(
                "子类会跟着搬：{label}/… → 新名字/…；{n} 个触发器的 nous.json 会被重写{}",
                if names.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", names.join("、"))
                }
            )
        } else {
            format!("会写成 {label}/新名字，词表里两级都留下；不影响已有触发器。")
        };
        let old = label.clone();
        div()
            .id("cat-form-scrim")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(t().p.scrim))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.triggers.cat_form = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("cat-form-dialog")
                    .w(t().d(360.))
                    .p(t().d(18.))
                    .rounded(t().r(9.))
                    .bg(rgb(t().p.overlay))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .flex()
                    .flex_col()
                    .on_click(|_: &ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .text_size(t().fs(13.))
                            .text_color(rgb(t().p.text))
                            .child(title),
                    )
                    .child(
                        div()
                            .mt(t().d(6.))
                            .text_size(t().fs(10.))
                            .line_height(t().d(15.))
                            .text_color(rgb(t().p.muted))
                            .child(desc),
                    )
                    .child(
                        div()
                            .mt(t().d(12.))
                            .h(t().d(31.))
                            .child(Input::new(&self.triggers.cat_form.as_ref().unwrap().input)),
                    )
                    .when_some(
                        self.triggers.cat_form.as_ref().and_then(|f| f.err.clone()),
                        |el, err| {
                            el.child(
                                div()
                                    .mt(t().d(7.))
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.danger))
                                    .child(err),
                            )
                        },
                    )
                    .child(
                        div()
                            .mt(t().d(14.))
                            .flex()
                            .justify_end()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("cf-cancel")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.triggers.cat_form = None;
                                        cx.notify();
                                    }))
                                    .child("取消"),
                            )
                            .child(
                                div()
                                    .id("cf-ok")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .bg(rgb(t().p.accent))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.on_accent))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let Some(v) = this
                                            .triggers
                                            .cat_form
                                            .as_ref()
                                            .map(|f| f.input.read(cx).value().trim().to_string())
                                        else {
                                            return;
                                        };
                                        if v.is_empty() || v.ends_with('/') {
                                            if let Some(f) = this.triggers.cat_form.as_mut() {
                                                f.err = Some("类别名不能是空的".into());
                                            }
                                            cx.notify();
                                            return;
                                        }
                                        if rename {
                                            let op = "rename";
                                            this.cat_apply(op, old.clone(), Some(v), window, cx);
                                        } else {
                                            this.cat_apply("add", v, None, window, cx);
                                        }
                                    }))
                                    .child(if rename { "改名" } else { "新建" }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn cat_del_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(label) = self.triggers.cat_del.clone() else {
            return div().into_any_element();
        };
        let (n, names) = self.cat_impact(&label);
        let kids: Vec<String> = self
            .triggers
            .data
            .as_ref()
            .map(|d| {
                d.categories
                    .iter()
                    .filter(|c| c.starts_with(&format!("{label}/")))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let body = if n > 0 {
            format!(
                "{n} 个触发器会变成「未分类」：{}。触发器本身不会被删，只是摘掉这个标签。",
                names.join("、")
            )
        } else {
            "没有触发器挂在这个类别上，删了不影响任何东西。".to_string()
        };
        let del = label.clone();
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(t().p.scrim))
            .child(
                div()
                    .w(t().d(400.))
                    .p(t().d(18.))
                    .rounded(t().r(9.))
                    .bg(rgb(t().p.overlay))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(t().fs(13.))
                            .text_color(rgb(t().p.text))
                            .child(format!("删除「{label}」")),
                    )
                    .child(
                        div()
                            .mt(t().d(6.))
                            .text_size(t().fs(10.))
                            .line_height(t().d(15.))
                            .text_color(rgb(t().p.muted))
                            .child(if kids.is_empty() {
                                "词表里这一项会被拿掉。".to_string()
                            } else {
                                format!("子类 {} 一起删。", kids.join("、"))
                            }),
                    )
                    .child(
                        div()
                            .mt(t().d(10.))
                            .p(t().d(9.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.danger))
                            .text_size(t().fs(10.))
                            .line_height(t().d(15.))
                            .text_color(rgb(t().p.danger))
                            .child(body),
                    )
                    .child(
                        div()
                            .mt(t().d(14.))
                            .flex()
                            .justify_end()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("cd-cancel")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.triggers.cat_del = None;
                                        cx.notify();
                                    }))
                                    .child("取消"),
                            )
                            .child(
                                div()
                                    .id("cd-ok")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .bg(rgb(t().p.danger))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(0xffffff))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.cat_apply("remove", del.clone(), None, window, cx);
                                    }))
                                    .child("删除"),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 类别栏底部那条「N 处改动 · 提交并推送」。
    fn cat_commit_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = &self.triggers.commit;
        if c.pending == 0 && !c.done && c.err.is_none() {
            return div().into_any_element();
        }
        let (line, color) = if let Some(err) = &c.err {
            (err.clone(), t().p.danger)
        } else if c.done {
            ("已提交并推送".to_string(), t().p.muted)
        } else {
            (format!("{} 处改动 · {}", c.pending, c.what), t().p.text_2)
        };
        div()
            .px(t().d(12.))
            .pt(t().d(8.))
            .pb(t().d(10.))
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .flex()
            .flex_col()
            .gap(t().d(7.))
            .child(
                div()
                    .text_size(t().fs(10.))
                    .line_height(t().d(14.))
                    .text_color(rgb(color))
                    .child(line),
            )
            .child(
                div()
                    .flex()
                    .gap(t().d(6.))
                    .when(c.pending > 0 && !c.busy, |el| {
                        el.child(
                            div()
                                .id("cs-sync")
                                .flex_1()
                                .h(t().d(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(t().r(5.))
                                .bg(rgb(t().p.accent))
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.on_accent))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cat_sync(window, cx);
                                }))
                                .child("提交并推送"),
                        )
                    })
                    .when(c.busy, |el| {
                        el.child(
                            div()
                                .flex_1()
                                .h(t().d(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.muted))
                                .child("提交中…"),
                        )
                    })
                    .when(c.done || c.err.is_some(), |el| {
                        el.child(
                            div()
                                .id("cs-hide")
                                .flex_1()
                                .h(t().d(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(t().r(5.))
                                .border(t().d(1.))
                                .border_color(rgb(t().p.line))
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.text_2))
                                .cursor_pointer()
                                .hover(|h| h.bg(rgb(t().p.hover)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let c = &mut this.triggers.commit;
                                    c.done = false;
                                    c.err = None;
                                    c.pending = 0;
                                    cx.notify();
                                }))
                                .child("知道了"),
                        )
                    }),
            )
            .into_any_element()
    }

    /// 彻底删除要多走一步：这是唯一一个「连备份都没了」的动作。
    fn ask_purge(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.triggers.confirm.name = name.to_string();
        self.triggers.confirm.open = true;
        self.triggers.confirm.purge = true;
        self.triggers.confirm.input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn ask_archive(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.triggers.confirm.name = name.to_string();
        self.triggers.confirm.open = true;
        self.triggers.confirm.purge = false;
        self.triggers.confirm.input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn confirm_archive(&mut self, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/archive") {
            self.notice(reason, true, cx);
            return;
        }
        let (Some(client), name) = (self.triggers.client.clone(), self.triggers.confirm.name.clone()) else {
            return;
        };
        self.triggers.confirm.open = false;
        self.triggers.busy = Some("归档".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = name.clone();
            let res = handle.spawn(async move { client.archive(&n).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.triggers.busy = None;
                match res {
                    Ok(Ok(out)) => {
                        let text = if out.dropped {
                            format!("已删掉 {name}（没发布过，仓库里本来就没有）")
                        } else if out.pushed {
                            format!("已归档 {name} · 左栏「已归档」里可以恢复")
                        } else {
                            format!("已在本地归档 {name}，但推送失败：{}", out.push_error)
                        };
                        this.notice(text, !out.pushed && !out.dropped, cx);
                        this.triggers.layer = Layer::Main;
                        this.load_trigger_list(true, cx);
                    }
                    Ok(Err(e)) => this.notice(format!("归档失败：{e}"), true, cx),
                    Err(e) => this.notice(format!("任务挂了：{e}"), true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn restore_trigger(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/restore") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else { return };
        let name = name.to_string();
        self.triggers.busy = Some(format!("恢复 {name}"));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = name.clone();
            let res = handle.spawn(async move { client.restore(&n).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.triggers.busy = None;
                match res {
                    Ok(Ok(out)) => this.notice(
                        if out.pushed {
                            format!("{name} 已从归档搬回来")
                        } else {
                            format!("已恢复 {name}，但推送失败：{}", out.push_error)
                        },
                        !out.pushed,
                        cx,
                    ),
                    Ok(Err(e)) => this.notice(format!("恢复失败：{e}"), true, cx),
                    Err(e) => this.notice(format!("任务挂了：{e}"), true, cx),
                }
                this.load_trigger_list(true, cx);
            });
        })
        .detach();
    }

    fn purge_trigger(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/purge") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else { return };
        let name = name.to_string();
        self.triggers.busy = Some(format!("彻底删除 {name}"));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let n = name.clone();
            let res = handle.spawn(async move { client.purge(&n).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.triggers.busy = None;
                match res {
                    Ok(Ok(out)) => this.notice(
                        if out.pushed {
                            format!("{name} 已彻底删除")
                        } else {
                            format!("已提交删除，但推送失败：{}", out.push_error)
                        },
                        !out.pushed,
                        cx,
                    ),
                    Ok(Err(e)) => this.notice(format!("彻底删除失败：{e}"), true, cx),
                    Err(e) => this.notice(format!("任务挂了：{e}"), true, cx),
                }
                this.load_trigger_list(true, cx);
            });
        })
        .detach();
    }

    fn sync_triggers(&mut self, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/categories") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else { return };
        self.triggers.busy = Some("同步".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { client.sync().await }).await;
            let _ = this.update(cx, |this, cx| {
                this.triggers.busy = None;
                match res {
                    Ok(Ok(out)) => this.notice(
                        if out.pushed {
                            "词表 / 清单已提交并推送".to_string()
                        } else {
                            format!("已同步，但推送失败：{}", out.push_error)
                        },
                        !out.pushed,
                        cx,
                    ),
                    Ok(Err(e)) => this.notice(format!("同步失败：{e}"), true, cx),
                    Err(e) => this.notice(format!("任务挂了：{e}"), true, cx),
                }
                this.load_trigger_list(true, cx);
            });
        })
        .detach();
    }

    // ── 向导 ───────────────────────────────────────────────

    fn open_wizard(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.triggers.wizard.step = 1;
        self.triggers.wizard.err = None;
        // 每次都是一张白纸 —— 不会再预置 `at|epoch|…` 那种样例。
        self.triggers.wizard.params.clear();
        self.triggers.wizard.param_sel = 0;
        self.triggers.layer = Layer::Wizard;
        cx.notify();
    }

    fn wizard_step(&mut self, step: u8, cx: &mut Context<Self>) {
        self.triggers.wizard.step = step.clamp(1, 3);
        self.triggers.wizard.err = None;
        cx.notify();
    }

    // ── 向导第 2 步：参数声明（左列表 + 右详情）──────────

    fn wizard_param_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = |ph: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        self.triggers.wizard.params.push(ParamDraft {
            name: input("参数名"),
            label: input("给人看的标签"),
            help: input("什么时候用这个参数"),
            default: input("默认值（可空）"),
            options: input("选项，逗号分隔"),
            kind: "string".to_string(),
            required: false,
        });
        self.triggers.wizard.param_sel = self.triggers.wizard.params.len() - 1;
        cx.notify();
    }

    fn wizard_param_del(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.triggers.wizard.params.len() {
            self.triggers.wizard.params.remove(idx);
        }
        let len = self.triggers.wizard.params.len();
        if self.triggers.wizard.param_sel >= len && len > 0 {
            self.triggers.wizard.param_sel = len - 1;
        }
        cx.notify();
    }

    fn wizard_param_select(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.triggers.wizard.param_sel = idx;
        cx.notify();
    }

    fn wizard_param_set_kind(&mut self, idx: usize, kind: &'static str, cx: &mut Context<Self>) {
        if let Some(d) = self.triggers.wizard.params.get_mut(idx) {
            d.kind = kind.to_string();
        }
        cx.notify();
    }

    fn wizard_param_toggle_required(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(d) = self.triggers.wizard.params.get_mut(idx) {
            d.required = !d.required;
        }
        cx.notify();
    }

    fn create_trigger(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.trigger_write_gate("POST", "/v1/trigger-projects/create") {
            self.notice(reason, true, cx);
            return;
        }
        let Some(client) = self.triggers.client.clone() else { return };
        let name = self.triggers.wizard.name.read(cx).value().trim().to_string();
        let summary = self.triggers.wizard.summary.read(cx).value().trim().to_string();
        let category = self
            .triggers
            .wizard
            .category
            .read(cx)
            .value()
            .split(['/', ',', '，'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if name.is_empty() || summary.is_empty() {
            self.triggers.wizard.err = Some("名字和一句话说明都不能空".into());
            cx.notify();
            return;
        }
        let params = params_json(&self.triggers.wizard.params, cx);
        self.triggers.wizard.busy = true;
        self.triggers.wizard.err = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            // 1. 建目录 + 骨架（未发布）
            let create = {
                let c = client.clone();
                let body = NewTrigger {
                    name: name.clone(),
                    summary: summary.clone(),
                    category: category.clone(),
                };
                handle.spawn(async move { c.create(&body).await }).await
            };
            let created = match create {
                Ok(Ok(_)) => true,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.triggers.wizard.busy = false;
                        this.triggers.wizard.err = Some(format!("建失败：{e}"));
                        cx.notify();
                    });
                    false
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.triggers.wizard.busy = false;
                        this.triggers.wizard.err = Some(format!("任务挂了：{e}"));
                        cx.notify();
                    });
                    false
                }
            };
            if !created {
                return;
            }
            // 2. 有参数就写回 nous.json（建接口只收 name/summary/category）
            if !params.is_empty() {
                let read = {
                    let c = client.clone();
                    let n = name.clone();
                    handle
                        .spawn(async move { c.file(&n, "nous.json").await })
                        .await
                };
                #[allow(clippy::collapsible_if)]
                if let Ok(Ok(file)) = read {
                    if let Ok(mut spec) =
                        serde_json::from_str::<serde_json::Value>(&file.text)
                    {
                        if let Some(obj) = spec.as_object_mut() {
                            obj.insert("params".into(), serde_json::Value::Array(params));
                        }
                        let text = serde_json::to_string_pretty(&spec).unwrap_or_default() + "\n";
                        let c = client.clone();
                        let (n, base) = (name.clone(), file.etag.clone());
                        let _ = handle
                            .spawn(async move { c.save(&n, "nous.json", &text, &base).await })
                            .await;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.triggers.wizard.busy = false;
                this.triggers.layer = Layer::Main;
                this.notice(
                    format!("已建 {name} · 未发布 · 去代码层点发布才会进 HEAD"),
                    false,
                    cx,
                );
                this.load_trigger_list(true, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

/// 类型的闭集 —— 跟 n8qkkj 的校验逐字一致，不让人手打错。
pub(crate) const PARAM_KINDS: [&str; 6] = ["epoch", "number", "string", "text", "boolean", "select"];

/// 一条草稿 → `nous.json` 里的 params 项。空名字直接丢掉（等于没这条）。
fn param_json(d: &ParamDraft, cx: &Context<Desktop>) -> Option<serde_json::Value> {
    let name = d.name.read(cx).value().trim().to_string();
    if name.is_empty() {
        return None;
    }
    let label = d.label.read(cx).value().trim().to_string();
    let help = d.help.read(cx).value().trim().to_string();
    let def = d.default.read(cx).value().trim().to_string();
    let mut obj = serde_json::json!({
        "name": name,
        "type": d.kind,
        "required": d.required,
    });
    if !label.is_empty() {
        obj["label"] = serde_json::Value::String(label);
    }
    if !help.is_empty() {
        obj["help"] = serde_json::Value::String(help);
    }
    if !def.is_empty() {
        obj["default"] = match d.kind.as_str() {
            "number" => def.parse::<f64>().map(serde_json::Value::from).unwrap_or_else(|_| serde_json::Value::String(def.clone())),
            "boolean" => serde_json::Value::Bool(def == "true"),
            _ => serde_json::Value::String(def),
        };
    }
    if d.kind == "select" {
        let options: Vec<String> = d
            .options
            .read(cx)
            .value()
            .split([',', '，'])
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect();
        if !options.is_empty() {
            obj["options"] = serde_json::json!(options);
        }
    }
    Some(obj)
}

fn params_json<'a>(
    drafts: &'a [ParamDraft],
    cx: &'a Context<Desktop>,
) -> Vec<serde_json::Value> {
    drafts.iter().filter_map(|d| param_json(d, cx)).collect()
}

// ── 发布 / 回滚共用的两个纯函数 ─────────────────────────────────────────────

/// 这次失败到底是「正在发布，等这一趟跑完」还是真错误（Desk#41）。
///
/// 引擎同名发布互斥（Nous#109）：正在发布中再点发布 / 回滚 → **409 + `stage:"lock"`**。
/// 它不是失败 —— 人要做的事就是等，所以不该跟网络错误一个待遇（红错 + 「发布失败：…」）。
///
/// 只有 409 **并且**文案看起来像 busy / 正在发布才认：保存那边也用 409 表示 etag 不符，
/// 那条不能变成「正在发布」。返回 `Some(文案)` = 走提示（非红），`None` = 走真错误那条路。
fn publish_busy_text(err: &EngineError) -> Option<String> {
    let EngineError::Engine { status, message, body } = err else {
        // 连接断了 / 任务挂了：这是真错误，不在这里拦。
        return None;
    };
    if *status != 409 {
        return None;
    }
    let body = body.as_deref().unwrap_or_default();
    let stage = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("stage").and_then(|s| s.as_str()).map(str::to_owned))
        .unwrap_or_default();
    let busy = stage == "lock"
        || message.contains("正在发布")
        || message.contains("busy")
        || body.contains("\"lock\"");
    busy.then(|| "正在发布，等这一趟跑完再试".to_string())
}

#[cfg(test)]
mod param_tests {
    use super::PARAM_KINDS;

    #[test]
    fn kinds_match_engine_closed_set() {
        // 客户端这张表写错一个，建出来的触发器就被引擎 422 拒掉 —— 钉住它。
        assert_eq!(PARAM_KINDS, ["epoch", "number", "string", "text", "boolean", "select"]);
    }
}

#[cfg(test)]
mod cat_pick_tests {
    use super::pick_vocab;
    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn draft_categories_join_the_vocab() {
        // 词表还没同步（比如刚在别的窗口改过）时，勾着的类别不能从弹层里消失。
        let got = pick_vocab(&v(&["工程"]), &v(&["工程", "工程/发布"]));
        assert_eq!(got, v(&["工程", "工程/发布"]));
    }

    #[test]
    fn children_stay_under_their_parent() {
        // 按层级数排会把 `工程/发布` 甩到 `时间` 后面 —— 看着像挂错了爹。
        let got = pick_vocab(&v(&["工程/发布", "时间/一次", "工程", "时间"]), &[]);
        assert_eq!(got, v(&["工程", "工程/发布", "时间", "时间/一次"]));
    }

    #[test]
    fn duplicates_collapse() {
        let got = pick_vocab(&v(&["工程", "工程"]), &v(&["工程"]));
        assert_eq!(got, v(&["工程"]));
    }
}

// ── 渲染 ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod publish_busy_tests {
    use super::publish_busy_text;
    use nous_engine::EngineError;

    fn engine(status: u16, message: &str, body: Option<&str>) -> EngineError {
        EngineError::Engine {
            status,
            message: message.to_string(),
            body: body.map(str::to_owned),
        }
    }

    /// 票面验收 2：409（Nous#109 的 busy 锁）不许跟网络错误一个待遇。
    #[test]
    fn publish_busy_lock_is_not_an_error() {
        let text = publish_busy_text(&engine(
            409,
            "[lock] 正在发布中：repo-watch",
            Some(r#"{"error":"正在发布中：repo-watch","stage":"lock"}"#),
        ));
        let text = text.expect("409 要认成「正在发布」");
        assert!(text.contains("正在发布"), "文案要说是正在发布：{text}");
        assert!(text.contains("等这一趟跑完"), "要给出可做的事：{text}");
        // 不许把引擎原文混进去当红错（那是「发布失败」的样子）。
        assert!(!text.contains("发布失败"), "409 不该写成失败：{text}");
    }

    /// 没带 `stage` 的 409 也认 —— 引擎只要说「busy / 正在发布」就够。
    #[test]
    fn plain_409_counts_as_busy() {
        assert!(publish_busy_text(&engine(409, "正在发布中", None)).is_some());
        assert!(publish_busy_text(&engine(409, "busy: repo-watch", None)).is_some());
        // 但 409 说别的（比如保存的 etag 冲突）不算「正在发布」。
        assert!(publish_busy_text(&engine(409, "etag 不符", None)).is_none());
    }

    /// 422 带 `stage:check|build|index|commit` 是真失败，要走红错那条路。
    #[test]
    fn stage_failures_stay_errors() {
        assert!(publish_busy_text(&engine(422, "[build] 编不过", None)).is_none());
        assert!(publish_busy_text(&engine(500, "炸了", None)).is_none());
    }
}

/// 「谁受影响」那张三列表（Desk#69）：组合 / 传的参数 / 回滚后。
///
/// **一处实现三处用**：发布 preflight 的回执、回滚回执、回滚确认屏都调这一个。
/// 判定（哪些组合会坏）**必须是引擎回包** —— 这里只摆字，不算 diff。
/// 表头那枚标签由调用方写（`Impact::source` 的 `tag()`），因为它要和节名拼在一起。
fn impact_table(table: &crate::trigger_refs::Impact) -> AnyElement {
    fn col(label: &str, width: Option<f32>) -> AnyElement {
        let mut el = div()
            .text_size(t().fs(9.))
            .text_color(rgb(t().p.faint));
        el = match width {
            Some(w) => el.w(t().d(w)).flex_none(),
            None => el.flex_1().min_w(t().d(0.)),
        };
        el.child(label.to_string()).into_any_element()
    }

    let rows: Vec<AnyElement> = table
        .rows
        .iter()
        .map(|r| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(t().d(8.))
                .px(t().d(7.))
                .py(t().d(4.))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .when(r.bad, |el| el.bg(rgb(t().p.warn_soft)))
                .child(
                    div()
                        .w(t().d(96.))
                        .flex_none()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.text))
                        .whitespace_nowrap()
                        .text_overflow(TextOverflow::Truncate("…".into()))
                        .child(r.combo.clone()),
                )
                .child(
                    div()
                        .w(t().d(128.))
                        .flex_none()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.muted))
                        .whitespace_nowrap()
                        .text_overflow(TextOverflow::Truncate("…".into()))
                        .child(r.params.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_size(t().fs(9.5))
                        .line_height(t().d(14.))
                        .text_color(rgb(if r.bad { t().p.warn } else { t().p.text_2 }))
                        .child(r.verdict.clone()),
                )
                .into_any_element()
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .rounded(t().r(5.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(8.))
                .px(t().d(7.))
                .py(t().d(5.))
                .bg(rgb(t().p.panel_alt))
                .child(col("组合", Some(96.)))
                .child(col("传的参数", Some(128.)))
                .child(col("回滚后", None)),
        )
        .children(rows)
        .children(table.rows.is_empty().then(|| {
            div()
                .px(t().d(7.))
                .py(t().d(6.))
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.faint))
                .child(table.empty.unwrap_or("没人受影响"))
        }))
        .children(table.note.map(|note| {
            div()
                .px(t().d(7.))
                .py(t().d(5.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .text_size(t().fs(9.))
                .line_height(t().d(13.))
                .text_color(rgb(t().p.faint))
                .child(note)
        }))
        .into_any_element()
}

/// 发布那一节的「谁受影响」：三态各画各的，**跳过 = 不画**（不是画一句空话）。
fn publish_impact_section(judgement: crate::trigger_refs::Judgement) -> Option<AnyElement> {
    use crate::trigger_refs::Judgement;
    let shell = |body: AnyElement| -> AnyElement {
        div()
            .pt(t().d(7.))
            .border_t(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .flex()
            .flex_col()
            .gap(t().d(5.))
            .child(
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.muted))
                    .child(format!("谁受影响 · {}", crate::trigger_refs::ENGINE_TAG)),
            )
            .child(body)
            .into_any_element()
    };
    match judgement {
        Judgement::Skip => None,
        // `affected: null`（组合名单没装配 / 老内核的缺字段）—— 不画表，也不说「没人坏」。
        Judgement::Unknown => Some(shell(
            div()
                .text_size(t().fs(9.5))
                .line_height(t().d(14.))
                .text_color(rgb(t().p.muted))
                .child(
                    "引擎判不了这次会弄坏谁（它那边的组合名单没装配，affected 是 null）——\
                     这不等于「没人坏」，发布照常。",
                )
                .into_any_element(),
        )),
        Judgement::Known(rows) => {
            let table = crate::trigger_refs::impact(Some(&rows), &[]);
            Some(shell(impact_table(&table)))
        }
    }
}

/// 分配弹层里那串候选：词表 ∪ 已勾选的，父在子前、同级按名字。
fn pick_vocab(categories: &[String], draft: &[String]) -> Vec<String> {
    let mut out: Vec<String> = categories.to_vec();
    for c in draft {
        if !out.iter().any(|v| v == c) {
            out.push(c.clone());
        }
    }
    // 字典序 = 父在子前、子紧跟在父后面（`工程` < `工程/发布` < `时间`）。
    // 别按层级数排：那样 `工程/发布` 会掉到 `时间` 后面，看着像挂错了爹。
    out.sort();
    out.dedup();
    out
}

fn status_of(item: &TriggerItem) -> (&'static str, u32, u32) {
    if item.error.as_deref().is_some_and(|e| !e.is_empty()) {
        ("清单坏了", t().p.danger_soft, t().p.danger)
    } else if !item.tracked {
        ("未发布", t().p.warn_soft, t().p.warn)
    } else if item.dirty {
        ("有改动", t().p.warn_soft, t().p.warn)
    } else {
        ("已发布", t().p.accent_soft, t().p.accent_fg)
    }
}

use crate::category::{CatNode, is_under};
use crate::templates::status_pill;
use crate::sync_state::{SyncFacts, Tone, sync_state};

impl Desktop {
    pub(crate) fn render_triggers(&self, cx: &mut Context<Self>) -> AnyElement {
        let layer = self.triggers.layer;
        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w(t().d(0.))
            .bg(rgb(t().p.panel))
            .child(self.trigger_top(cx))
            .child(self.trigger_body(cx));
        // Desk#13 返工：写端点等票期间保持可见但不可用，理由逐字来自 capabilities。
        if let Some(reason) = self.endpoint_disabled_reason("POST", "/v1/trigger-projects/create") {
            root = root.child(
                div()
                    .px(t().d(14.))
                    .py(t().d(4.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.text_2))
                    .child(reason),
            );
        }
        if layer == Layer::Detail {
            root = root
                .child(self.trigger_scrim(cx))
                .child(self.trigger_detail(cx));
        }
        if layer == Layer::Code {
            root = root.child(self.trigger_code(cx));
        }
        if layer == Layer::Fires {
            root = root.child(self.trigger_fires(cx));
        }
        if layer == Layer::Test {
            root = root.child(self.trigger_test(cx));
        }
        if layer == Layer::Refs {
            root = root.child(self.trigger_refs(cx));
        }
        if layer == Layer::Wizard {
            root = root.child(self.trigger_wizard(cx));
        }
        if self.triggers.pending_path.is_some() {
            root = root.child(self.trigger_pending_overlay(cx));
        }
        if self.triggers.archived_detail.is_some() {
            root = root
                .child(self.trigger_scrim(cx))
                .child(self.trigger_archived_detail(cx));
        }
        if self.triggers.confirm.open {
            root = root
                .child(self.trigger_confirm_scrim(cx))
                .child(self.trigger_confirm(cx));
        }
        root.into_any_element()
    }

    fn trigger_top(&self, cx: &mut Context<Self>) -> AnyElement {
        let head = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.repo.as_ref())
            .and_then(|r| r.head.clone())
            .unwrap_or_else(|| "—".into());
        let branch = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.repo.as_ref())
            .and_then(|r| r.branch.clone())
            .unwrap_or_else(|| "—".into());
        let dirty = self.triggers.dirty_count();
        let unpublished = self.triggers.unpublished_count();
        let repo_state = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.repo.as_ref());
        let (sync_text, tone) = sync_state(
            repo_state.map(|r| SyncFacts::of(r.ahead, r.behind, r.dirty)),
            dirty,
            unpublished,
        );
        let sync_color = match tone {
            Tone::Ok => t().p.accent,
            Tone::Warn => t().p.warn,
            Tone::Idle => t().p.muted,
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(10.))
            .h(t().d(56.))
            .px(t().d(20.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line))
            .bg(rgb(t().p.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(t().d(26.))
                    .rounded(t().r(7.))
                    .bg(rgb(t().p.surface))
                    .child(
                        Icon::new(IconName::Bolt)
                            .size(t().d(15.))
                            .text_color(rgb(t().p.text_2)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(t().fs(13.5))
                            .text_color(rgb(t().p.text))
                            .child("trigger"),
                    )
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(format!("Nous-Trigger · {branch} · {head}")),
                    ),
            )
            .child(
                div()
                    .ml(t().d(12.))
                    .h(t().d(19.))
                    .px(t().d(6.))
                    .flex()
                    .items_center()
                    .rounded(t().r(4.))
                    .bg(rgb(t().p.surface))
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(format!(
                        "{} 个触发器",
                        self.triggers.data.as_ref().map_or(0, |d| d.triggers.len())
                    )),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("trigger-sync")
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(26.))
                    .px(t().d(9.))
                    .rounded(t().r(13.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.sync_triggers(cx);
                    }))
                    .child(
                        div()
                            .size(t().d(6.))
                            .rounded(t().r(3.))
                            .bg(rgb(sync_color)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(if self.triggers.busy.is_some() {
                                "同步中…".to_string()
                            } else {
                                sync_text
                            }),
                    ),
            )
            .child(
                div()
                    .id("trigger-refresh")
                    .flex()
                    .items_center()
                    .gap(t().d(5.))
                    .h(t().d(24.))
                    .px(t().d(8.))
                    .rounded(t().r(5.))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.load_trigger_list(true, cx);
                    }))
                    .child(
                        Icon::new(IconName::RefreshCw)
                            .size(t().d(13.))
                            .text_color(rgb(t().p.muted)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.muted))
                            .child("重扫"),
                    ),
            )
            .child(
                div()
                    .id("trigger-new")
                    .flex()
                    .items_center()
                    .gap(t().d(5.))
                    .h(t().d(28.))
                    .px(t().d(11.))
                    .rounded(t().r(6.))
                    .bg(rgb(t().p.accent))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_wizard(window, cx);
                    }))
                    .child(
                        Icon::new(IconName::Plus)
                            .size(t().d(13.))
                            .text_color(rgb(t().p.on_accent)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.on_accent))
                            .child("新建触发器"),
                    ),
            )
            .into_any_element()
    }

    fn trigger_body(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(t().d(0.))
            .child(self.trigger_cats(cx))
            .child(self.trigger_content(cx))
            .into_any_element()
    }

    fn trigger_cats(&self, cx: &mut Context<Self>) -> AnyElement {
        let data = self.triggers.data.as_ref();
        let all = data.map_or(0, |d| d.triggers.len());
        let archived = data.map_or(0, |d| d.archived.len());
        let uncat = data
            .map(|d| d.triggers.iter().filter(|t| t.category.is_empty()).count())
            .unwrap_or(0);
        // 树和计数走 `category.rs` —— 跟模板那边**同一套**。以前这里手搓了一个
        // `BTreeMap` 计数 + `cats.sort()`：语义一模一样，只有排序不一样（那边按词表
        // 父在子前、这边纯字母序）。同样的东西写两遍、只有一处悄悄不一样，改一处就漏一处。
        let current = self.triggers.cat.clone();
        let tree: Vec<CatNode> = data
            .map(|d| {
                crate::category::build_tree(
                    &d.categories,
                    d.triggers.iter().map(|t| t.category.as_slice()),
                )
            })
            .unwrap_or_default();
        let mut rows = vec![];
        rows.push(self.trigger_cat_row(None, "全部", all, current.is_none(), cx));
        rows.push(self.trigger_cat_row(Some(UNCATEGORIZED), "未分类", uncat, current.as_deref() == Some(UNCATEGORIZED), cx));
        for node in &tree {
                let depth = node.depth;
                let label = node.label.clone();
                let count = node.count;
                let cat = &node.path;
                let on = current.as_deref() == Some(node.path.as_str());
                let c = node.path.clone();
                let right = node.path.clone();
                rows.push(
                    div()
                        .id(ElementId::Name(format!("tcat-{cat}").into()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .h(t().d(29.))
                        .pl(t().d(14. + depth as f32 * 16.))
                        .pr(t().d(14.))
                        .cursor_pointer()
                        .when(on, |el| el.bg(rgb(t().p.hover)))
                        .hover(|h| h.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.triggers.cat = Some(c.clone());
                            this.triggers.layer = Layer::Main;
                            cx.notify();
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                this.triggers.cat = Some(right.clone());
                                this.triggers.layer = Layer::Main;
                                this.triggers.cat_menu = Some(CatMenu {
                                    label: right.clone(),
                                    x: ev.position.x.into(),
                                    y: ev.position.y.into(),
                                });
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .text_size(t().fs(12.))
                                .text_color(rgb(if count == 0 { t().p.muted } else { t().p.text_2 }))
                                .child(label.to_string()),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.muted))
                                .child(count.to_string()),
                        )
                        .into_any_element(),
                );
            }
        rows.push(
            div()
                .id("tcat-archived")
                .mt(t().d(8.))
                .pt(t().d(8.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .flex()
                .flex_row()
                .items_center()
                .h(t().d(34.))
                .px(t().d(14.))
                .cursor_pointer()
                .when(current.as_deref() == Some(ARCHIVED), |el| el.bg(rgb(t().p.hover)))
                .hover(|h| h.bg(rgb(t().p.hover)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.triggers.cat = Some(ARCHIVED.to_string());
                    this.triggers.layer = Layer::Main;
                    cx.notify();
                }))
                .child(
                    Icon::new(IconName::Archive)
                        .size(t().d(13.))
                        .text_color(rgb(t().p.muted)),
                )
                .child(
                    div()
                        .ml(t().d(6.))
                        .text_size(t().fs(12.))
                        .text_color(rgb(t().p.text_2))
                        .child("已归档"),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.muted))
                        .child(archived.to_string()),
                )
                .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .w(t().d(214.))
            .flex_none()
            .h_full()
            .bg(rgb(t().p.panel_alt))
            .border_r(t().d(1.))
            .border_color(rgb(t().p.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(t().d(14.))
                    .pt(t().d(14.))
                    .pb(t().d(9.))
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child("类别"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(format!("{}", tree.len())),
                    ),
            )
            .child(
                div()
                    .id("trigger-cats-scroll")
                    .flex_1()
                    .min_h(t().d(0.))
                    .overflow_y_scroll()
                    .children(rows)
                    .child(self.cat_commit_bar(cx)),
            )
            .child(
                div()
                    .p(t().d(11.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.muted))
                    .child("/opt/Nous-Trigger\nindex.mjs 扫出来的"),
            )
            .into_any_element()
    }

    fn trigger_cat_row(
        &self,
        value: Option<&str>,
        label: &str,
        count: usize,
        on: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = match value {
            None => "tcat-all".to_string(),
            Some(v) => format!("tcat-{v}"),
        };
        let value = value.map(str::to_owned);
        div()
            .id(ElementId::Name(id.into()))
            .flex()
            .flex_row()
            .items_center()
            .h(t().d(29.))
            .px(t().d(14.))
            .cursor_pointer()
            .when(on, |el| el.bg(rgb(t().p.hover)))
            .hover(|h| h.bg(rgb(t().p.hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.triggers.cat = value.clone();
                this.triggers.layer = Layer::Main;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(t().fs(12.))
                    .text_color(rgb(if on { t().p.text } else { t().p.text_2 }))
                    .child(label.to_string()),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn trigger_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let filtered = self.filtered_triggers(cx);
        let archived_view = self.triggers.cat.as_deref() == Some(ARCHIVED);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(t().d(0.))
            .child(self.trigger_filters(cx))
            .child(self.trigger_tools(cx))
            .child(if archived_view {
                self.trigger_archived_list(cx)
            } else {
                self.trigger_grid(filtered, cx)
            })
            .into_any_element()
    }

    fn filtered_triggers(&self, cx: &mut Context<Self>) -> Vec<TriggerItem> {
        let Some(data) = &self.triggers.data else {
            return vec![];
        };
        let needle = self.triggers.search.read(cx).value().trim().to_lowercase();
        data.triggers
            .iter()
            .filter(|item| {
                let status = status_of(item).0;
                let by_status = match self.triggers.status {
                    StatusFilter::All => true,
                    StatusFilter::Ok => status == "已发布",
                    StatusFilter::Dirty => status == "有改动",
                    StatusFilter::Unpublished => status == "未发布",
                    StatusFilter::Broken => status == "清单坏了",
                };
                let by_cat = match self.triggers.cat.as_deref() {
                    None | Some(ARCHIVED) => true,
                    Some(UNCATEGORIZED) => item.category.is_empty(),
                    Some(cat) => item.category.iter().any(|c| is_under(c, cat)),
                };
                // 搜名字 / 说明 / 类别之外，还要能按**参数名**和**二进制名**捞 ——
                // 「哪个触发器收 epoch」这种问题不该靠翻卡片。
                let mut hay = format!(
                    "{} {} {} {}",
                    item.name,
                    item.summary,
                    item.version,
                    item.category.join(" ")
                );
                if let Some(b) = &item.binary {
                    hay.push(' ');
                    hay.push_str(b);
                }
                for p in &item.params {
                    hay.push(' ');
                    hay.push_str(&p.name);
                    hay.push(' ');
                    hay.push_str(&p.kind);
                    if let Some(l) = &p.label {
                        hay.push(' ');
                        hay.push_str(l);
                    }
                    if let Some(h) = &p.help {
                        hay.push(' ');
                        hay.push_str(h);
                    }
                    for o in &p.options {
                        hay.push(' ');
                        hay.push_str(o);
                    }
                }
                let hay = hay.to_lowercase();
                by_status && by_cat && (needle.is_empty() || hay.contains(&needle))
            })
            .cloned()
            .collect()
    }

    fn trigger_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let data = self.triggers.data.as_ref();
        let count = |f: StatusFilter| {
            data.map(|d| {
                d.triggers
                    .iter()
                    .filter(|t| match f {
                        StatusFilter::All => true,
                        StatusFilter::Ok => status_of(t).0 == "已发布",
                        StatusFilter::Dirty => status_of(t).0 == "有改动",
                        StatusFilter::Unpublished => status_of(t).0 == "未发布",
                        StatusFilter::Broken => status_of(t).0 == "清单坏了",
                    })
                    .count()
            })
            .unwrap_or(0)
        };
        let mut children: Vec<AnyElement> = vec![];
        for (filter, dot) in [
            (StatusFilter::All, None),
            (StatusFilter::Ok, Some(t().p.accent)),
            (StatusFilter::Dirty, Some(t().p.warn)),
            (StatusFilter::Unpublished, Some(t().p.warn)),
            (StatusFilter::Broken, Some(t().p.danger)),
        ] {
            let on = self.triggers.status == filter;
            let n = count(filter);
            children.push(
                div()
                    .id(ElementId::Name(format!("tfilter-{filter:?}").into()))
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(26.))
                    .px(t().d(9.))
                    .rounded(t().r(5.))
                    .cursor_pointer()
                    .when(on, |el| el.bg(rgb(t().p.surface)))
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.triggers.status = filter;
                        cx.notify();
                    }))
                    .children(dot.map(|c| {
                        div()
                            .size(t().d(5.))
                            .rounded(t().r(2.5))
                            .bg(rgb(c))
                    }))
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(if on { t().p.text } else { t().p.muted }))
                            .child(filter.label()),
                    )
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(n.to_string()),
                    )
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(2.))
            .h(t().d(44.))
            .px(t().d(20.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .children(children)
            .into_any_element()
    }

    fn trigger_tools(&self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.filtered_triggers(cx).len();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(10.))
            .px(t().d(20.))
            .pt(t().d(12.))
            .pb(t().d(10.))
            .child(
                div()
                    .w(t().d(220.))
                    .h(t().d(28.))
                    .child(Input::new(&self.triggers.search)),
            )
            .child(
                div()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.muted))
                    .child(format!("{n} 个 · 按最近改动")),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.muted))
                    .child("保存 ≠ 发布"),
            )
            .into_any_element()
    }

    fn trigger_grid(&self, rows: Vec<TriggerItem>, cx: &mut Context<Self>) -> AnyElement {
        // 三态：坏了 / 在等 / 这一档空。长相由 `states` 统一，这里只说为什么。
        if let Some(e) = &self.triggers.error {
            return crate::states::view(
                crate::states::Phase::failed(e),
                Some(crate::states::retry_button(
                    "trigger-retry",
                    "重新拉一次",
                    cx.listener(|this, _: &ClickEvent, _, cx| this.load_trigger_list(true, cx)),
                )),
            );
        }
        if self.triggers.loading && self.triggers.data.is_none() {
            return crate::states::view(
                crate::states::Phase::loading("正在等引擎回触发器清单"),
                None,
            );
        }
        if rows.is_empty() {
            return crate::states::view(
                crate::states::Phase::empty(
                    "这一档没有触发器",
                    Some("换个筛选，或者点「新建触发器」"),
                ),
                None,
            );
        }
        let rows: Vec<AnyElement> = rows
            .iter()
            .map(|item| self.trigger_row(item, cx))
            .collect();
        // 一行一条（模板页 `preset_row` 的形状）：不再折成卡片网格 ——
        // 列表就是列表，扫名字的时候眼睛只往下走。
        div()
            .id("trigger-list-scroll")
            .flex_1()
            .min_h(t().d(0.))
            .overflow_y_scroll()
            .track_scroll(&self.triggers.scroll)
            .child(div().flex().flex_col().px(t().d(12.)).pb(t().d(16.)).children(rows))
            .into_any_element()
    }

    /// 一行 = 一个触发器。骨架照模板页的 `preset_row`：
    /// 点行只负责选中（右侧出详情），行尾那个按钮才是另一个动作；
    /// 右键走 `PopupMenu`（翻边 / Esc / 点空白由库管）。
    ///
    /// 卡片上原来有的东西一条不砍：图标方块、名字、摘要、类别 chip、状态、
    /// 参数数、脏文件数、二进制名 —— 只是从「块」排成「行」。
    fn trigger_row(&self, item: &TriggerItem, cx: &mut Context<Self>) -> AnyElement {
        let (label, bg, fg) = status_of(item);
        let name = item.name.clone();
        let pick_name = item.name.clone();
        let code_name = item.name.clone();
        let hover_name = item.name.clone();
        let over_name = item.name.clone();
        let drag_name = item.name.clone();
        let drop_name = item.name.clone();
        let picked = self.triggers.selected.as_deref() == Some(item.name.as_str());
        let hovered = self.triggers.hover.as_deref() == Some(item.name.as_str());
        let dropping = self.triggers.drop_target.as_deref() == Some(item.name.as_str());
        let tile = tile_color(&item.name);
        let params = item.params.len();
        let dirty = item.dirty_files;
        let cats: Vec<String> = if item.category.is_empty() {
            vec!["未分类".to_string()]
        } else {
            item.category.iter().take(2).cloned().collect()
        };

        let row = div()
            .relative()
            .flex()
            .items_center()
            .gap(t().d(10.))
            .p(t().d(10.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_strong))
            .bg(rgb(if picked { t().p.hover } else { t().p.panel }))
            .id(ElementId::Name(format!("trow-{}", item.name).into()))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(t().p.line_soft)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.triggers.drop_target = None;
                this.select_trigger(&pick_name.clone(), cx);
            }))
            // 拖拽排序：拖起来的是一条「名字」，落到哪行就占那行的位置。
            .on_drag(
                DragTrigger {
                    name: item.name.clone(),
                },
                |value, _offset, _window, cx| {
                    cx.new(|_| TriggerGhost {
                        name: value.name.clone(),
                    })
                },
            )
            .on_drag_move(cx.listener({
                let over_name = over_name.clone();
                move |this: &mut Self,
                      _ev: &DragMoveEvent<DragTrigger>,
                      _: &mut Window,
                      cx: &mut Context<Self>| {
                    if this.triggers.drop_target.as_deref() != Some(over_name.as_str()) {
                        this.triggers.drop_target = Some(over_name.clone());
                        cx.notify();
                    }
                }
            }))
            .on_drop(cx.listener({
                let drop_name = drop_name.clone();
                move |this: &mut Self,
                      dragged: &DragTrigger,
                      _: &mut Window,
                      cx: &mut Context<Self>| {
                    this.drop_trigger_on(&dragged.name, &drop_name, cx);
                }
            }))
            .on_hover(cx.listener({
                let hover_name = hover_name.clone();
                move |this: &mut Self, hovered: &bool, _: &mut Window, cx: &mut Context<Self>| {
                    let now = hovered.then(|| hover_name.clone());
                    if this.triggers.hover != now {
                        this.triggers.hover = now;
                        cx.notify();
                    }
                }
            }))
            // 落点线：拖到哪一行，就在那行顶上画一条 —— 松手会插到那儿。
            .children(dropping.then(|| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(t().d(2.))
                    .bg(rgb(t().p.accent))
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(t().d(30.))
                    .rounded(t().r(8.))
                    .bg(rgb(tile))
                    .text_size(t().fs(13.))
                    .text_color(rgb(t().p.on_accent))
                    .child(item.name.chars().next().unwrap_or('?').to_uppercase().to_string()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(3.))
                    .flex_1()
                    .min_w(t().d(0.))
                    .overflow_hidden()
                    .child(
                        // 名字一行、摘要一行、chip 一行 —— 列表里不折行（折了行高就跳，扫不动）。
                        div()
                            .flex()
                            .items_center()
                            .gap(t().d(6.))
                            .child(
                                div()
                                    .text_size(t().fs(12.5))
                                    .text_color(rgb(t().p.text))
                                    .whitespace_nowrap()
                                    .text_overflow(TextOverflow::Truncate("…".into()))
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.faint))
                                    .child(format!("v{}", item.version)),
                            ),
                    )
                    .when(!item.summary.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(t().fs(12.))
                                .text_color(rgb(t().p.muted))
                                .whitespace_nowrap()
                                .text_overflow(TextOverflow::Truncate("…".into()))
                                .child(item.summary.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(t().d(4.))
                            .overflow_hidden()
                            .children(cats.into_iter().map(|c| {
                                div()
                                    .h(t().d(19.))
                                    .px(t().d(6.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(4.))
                                    .bg(rgb(t().p.line_soft))
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.text_2))
                                    .child(c)
                            }))
                            .child(status_pill(label, fg))
                            // 卡片下沿那两行字，并到 chip 行尾 —— 不再单独占一行。
                            .child(
                                div()
                                    .ml(t().d(2.))
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.text_2))
                                    .whitespace_nowrap()
                                    .child(match item.binary.clone() {
                                        Some(binary) => format!("{params} 参数 · {binary}"),
                                        None => format!("{params} 参数"),
                                    }),
                            )
                            .children((dirty > 0).then(|| {
                                div()
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(t().p.warn))
                                    .whitespace_nowrap()
                                    .child(format!("{dirty} 个文件"))
                            }))
                            // Desk#65：清单回包带 `counts` 才画 —— 不进面板就知道有没有事；
                            // 不带（老引擎）就不画，不拿别的数凑一个「大概」。
                            .children(
                                crate::trigger_fires::Fires::counts_of(item)
                                    .and_then(|c| crate::trigger_fires::Fires::card_line(&c))
                                    .map(|line| {
                                        div()
                                            .text_size(t().fs(10.))
                                            .text_color(rgb(t().p.muted))
                                            .whitespace_nowrap()
                                            .child(line)
                                    }),
                            )
                            // Desk#69：「被 N 个组合用」—— 反向清单的条数（combos 回包的投影）。
                            // 名单没到就不画，不拿 0 充「没人用」。
                            .children(
                                self.triggers
                                    .refs
                                    .count(&item.name)
                                    .filter(|n| *n > 0)
                                    .map(|n| {
                                        div()
                                            .text_size(t().fs(10.))
                                            .text_color(rgb(t().p.muted))
                                            .whitespace_nowrap()
                                            .child(format!("{n} 个组合用"))
                                    }),
                            ),
                    ),
            )
            // 排序：悬停那行露两个箭头（透明占位，不跳行）。拖拽的兜底 ——
            // 触控板手抖、或者根本不知道这行能拖的时候，总得有条路能排。
            .child({
                let up_name = item.name.clone();
                let down_name = item.name.clone();
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(t().d(1.))
                    .opacity(if hovered { 1.0 } else { 0.0 })
                    .child(
                        div()
                            .id(ElementId::Name(format!("tup-{}", item.name).into()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(t().d(13.))
                            .rounded(t().r(3.))
                            .cursor_pointer()
                            .text_color(rgb(t().p.muted))
                            .hover(|h| h.bg(rgb(t().p.line)).text_color(rgb(t().p.text)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.move_trigger(&up_name, -1, cx);
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(10.))
                                    .line_height(t().d(11.))
                                    .child("▲"),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(format!("tdown-{}", item.name).into()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(t().d(13.))
                            .rounded(t().r(3.))
                            .cursor_pointer()
                            .text_color(rgb(t().p.muted))
                            .hover(|h| h.bg(rgb(t().p.line)).text_color(rgb(t().p.text)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.move_trigger(&down_name, 1, cx);
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(10.))
                                    .line_height(t().d(11.))
                                    .child("▼"),
                            ),
                    )
            })
            // 行尾：README 上写过的那个动作 —— 打开代码。行体只负责选中，
            // 两个动作分开：多一次辨认，少一堆误触。
            .child(
                div()
                    .id(ElementId::Name(format!("tcode-{}", item.name).into()))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(t().d(3.))
                    .h(t().d(26.))
                    .px(t().d(8.))
                    .rounded(t().r(6.))
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.muted))
                    .hover(|h| h.bg(rgb(t().p.line)).text_color(rgb(t().p.link)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_code(&code_name.clone(), window, cx);
                    }))
                    .child("代码")
                    .child(div().text_size(t().fs(11.)).child("›")),
            );

        // 右键菜单：条目顺序 / 文案 / 动作映射在 `trigger_menu.rs`。
        // 只能在链尾挂：`context_menu()` 返回 `ContextMenu<Stateful<Div>>`，换个类型就串不下去。
        let this = cx.entity().downgrade();
        let target = crate::trigger_menu::TriggerTarget::new(item.name.clone());
        row.context_menu(move |menu, window, cx| {
            let this = this.clone();
            crate::trigger_menu::build_menu(menu, window, cx, &target, move |action, window, cx| {
                let _ = this.update(cx, |this, cx| this.on_trigger_menu(action, window, cx));
            })
        })
        .into_any_element()
    }

    fn trigger_archived_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self
            .triggers
            .data
            .as_ref()
            .map(|d| d.archived.clone())
            .unwrap_or_default();
        if rows.is_empty() {
            return div()
                .p(t().d(20.))
                .text_size(t().fs(12.))
                .text_color(rgb(t().p.muted))
                .child("归档里是空的。归档过的触发器会躺在这里，随时能搬回来。")
                .into_any_element();
        }
        let items: Vec<AnyElement> = rows
            .iter()
            .map(|row| self.archived_row(row, cx))
            .collect();
        div()
            .id("trigger-archived-scroll")
            .flex_1()
            .min_h(t().d(0.))
            .overflow_y_scroll()
            .p(t().d(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(t().r(9.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .overflow_hidden()
                    .children(items),
            )
            .into_any_element()
    }

    fn archived_row(&self, row: &ArchivedTrigger, cx: &mut Context<Self>) -> AnyElement {
        let name = row.name.clone();
        let restore = row.name.clone();
        let purge = row.name.clone();
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(t().d(10.))
            .p(t().d(12.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(t().d(30.))
                    .rounded(t().r(8.))
                    .bg(rgb(t().p.disabled))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.panel))
                    .child(row.name.chars().next().unwrap_or('?').to_uppercase().to_string()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(t().d(0.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(t().d(7.))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .child(row.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(format!("v{}", row.version.clone().unwrap_or_default())),
                            ),
                    )
                    .child(
                        div()
                            .mt(t().d(3.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .child(crate::text_clip::clip(row.summary.as_deref().unwrap_or("（没写说明）"), 60)),
                    )
                    .child(
                        div()
                            .mt(t().d(4.))
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child(format!(
                                "{} · 归档于 {}",
                                row.category.join(" / "),
                                row.at.as_deref().unwrap_or("—")
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(t().d(6.))
                    .child(
                        div()
                            .id(ElementId::Name(format!("trestore-{restore}").into()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(t().d(24.))
                            .px(t().d(9.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.restore_trigger(&restore.clone(), cx);
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .child("恢复"),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(format!("tpurge-{purge}").into()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(t().d(24.))
                            .px(t().d(9.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.danger_soft))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.danger_soft)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.ask_purge(&purge.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.danger))
                                    .child("彻底删除"),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(format!("tview-{name}").into()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(t().d(24.))
                            .rounded(t().r(5.))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener({
                                let open = row.name.clone();
                                move |this, _: &ClickEvent, _, cx| {
                                    this.triggers.archived_detail = Some(open.clone());
                                    cx.notify();
                                }
                            }))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(t().d(13.))
                                    .text_color(rgb(t().p.muted)),
                            ),
                    ),
            )
            .child(div().w(t().d(0.)).child(name))
            .into_any_element()
    }

    /// 「已归档」点开的那一条：元信息 + 两个动作。
    ///
    /// 归档区是唯一一个「东西已经不在了」的地方，所以这一屏的用处不是看代码
    /// （代码还在仓库的 .archive/ 里，要看直接开文件），而是**删之前确认删的是哪个**。
    fn trigger_archived_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(name) = self.triggers.archived_detail.clone() else {
            return div().into_any_element();
        };
        let row = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.archived.iter().find(|a| a.name == name))
            .cloned();
        // 现在正有一份同名的在用 → 恢复会撞车，得先说明。
        let live = self
            .triggers
            .data
            .as_ref()
            .map(|d| d.triggers.iter().any(|t| t.name == name))
            .unwrap_or(false);
        let restore = name.clone();
        let purge = name.clone();
        let close = name.clone();

        div()
            .absolute()
            .top(t().d(56.))
            .right_0()
            .bottom_0()
            .w(t().d(392.))
            // 浮层要挡住下层：面板里的空白没 hitbox，否则点击会穿到卡片（坑.md 59）。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel_alt))
            .border_l(t().d(1.))
            .border_color(rgb(t().p.line))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(9.))
                    .p(t().d(16.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(t().d(30.))
                            .rounded(t().r(8.))
                            .bg(rgb(t().p.disabled))
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.panel))
                            .child(name.chars().next().unwrap_or('?').to_uppercase().to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(t().d(0.))
                            .child(
                                div()
                                    .text_size(t().fs(12.5))
                                    .text_color(rgb(t().p.text))
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(format!(
                                        "已归档 · v{}",
                                        row.as_ref()
                                            .and_then(|r| r.version.clone())
                                            .unwrap_or_default()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("tarch-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(t().d(24.))
                            .rounded(t().r(5.))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let _ = &close;
                                this.triggers.archived_detail = None;
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::Close).size(t().d(12.)).text_color(rgb(t().p.muted))),
                    ),
            )
            .child(
                div()
                    .id("tarch-scroll")
                    .flex_1()
                    .min_h(t().d(0.))
                    .overflow_y_scroll()
                    .p(t().d(16.))
                    .flex()
                    .flex_col()
                    .gap(t().d(12.))
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .line_height(t().d(16.))
                            .text_color(rgb(t().p.text_2))
                            .child(
                                row.as_ref()
                                    .and_then(|r| r.summary.clone())
                                    .unwrap_or_else(|| "（没写说明）".to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(t().d(5.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(t().d(6.))
                                    .children((row.as_ref().map(|r| r.category.clone()).unwrap_or_default()).into_iter().map(|c| {
                                        div()
                                            .px(t().d(5.))
                                            .h(t().d(18.))
                                            .flex()
                                            .items_center()
                                            .rounded(t().r(4.))
                                            .bg(rgb(t().p.surface))
                                            .text_size(t().fs(9.5))
                                            .text_color(rgb(t().p.text_2))
                                            .child(c)
                                            .into_any_element()
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(format!(
                                        "归档于 {}",
                                        row.as_ref()
                                            .and_then(|r| r.at.clone())
                                            .unwrap_or_else(|| "—".to_string())
                                    )),
                            ),
                    )
                    .when(live, |el| {
                        el.child(
                            div()
                                .p(t().d(9.))
                                .rounded(t().r(5.))
                                .border(t().d(1.))
                                .border_color(rgb(t().p.warn))
                                .text_size(t().fs(10.))
                                .line_height(t().d(15.))
                                .text_color(rgb(t().p.warn))
                                .child(format!(
                                    "现在仓库里已经有一份同名「{name}」在用 —— 恢复会撞车，先处理掉在用的那份。"
                                )),
                        )
                    })
                    .child(
                        div()
                            .p(t().d(9.))
                            .rounded(t().r(5.))
                            .bg(rgb(t().p.surface))
                            .text_size(t().fs(9.5))
                            .line_height(t().d(15.))
                            .text_color(rgb(t().p.muted))
                            .child("恢复 = 把它从 .archive/ 搬回仓库根、重扫索引、提交 + 推送。彻底删除 = 连备份一起删，找不回来。"),
                    ),
            )
            .child(
                div()
                    .p(t().d(16.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .flex()
                    .flex_row()
                    .gap(t().d(8.))
                    .child(
                        div()
                            .id("tarch-restore")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_1()
                            .h(t().d(30.))
                            .rounded(t().r(6.))
                            .bg(if live { rgb(t().p.disabled) } else { rgb(t().p.accent) })
                            .cursor_pointer()
                            .when(!live, |el| {
                                el.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.triggers.archived_detail = None;
                                    this.restore_trigger(&restore.clone(), cx);
                                }))
                            })
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.on_accent))
                                    .child(if live { "同名占用，先处理" } else { "恢复" }),
                            ),
                    )
                    .child(
                        div()
                            .id("tarch-purge")
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(t().d(30.))
                            .px(t().d(12.))
                            .rounded(t().r(6.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.danger_soft))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.danger_soft)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.ask_purge(&purge.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.danger))
                                    .child("彻底删除"),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 「这个文件改了还没保存，真要切走？」
    ///
    /// 只在编辑态且有未保存内容时出现。不是模态对话框 —— 它只挡这一下切换，
    /// 因为丢的是**当前屏幕上的文本**，别的什么都没动。
    fn trigger_pending_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(next) = self.triggers.pending_path.clone() else {
            return div().into_any_element();
        };
        let current = self.triggers.code.path.clone().unwrap_or_default();
        let name = self.triggers.code.name.clone().unwrap_or_default();
        div()
            .absolute()
            .top(t().d(56.))
            .left(t().d(214.))
            .right_0()
            .bottom_0()
            // 浮层要挡住下层：面板里的空白没 hitbox，否则点击会穿到卡片（坑.md 59）。
            .block_mouse_except_scroll()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(t().p.scrim))
            .child(
                div()
                    .w(t().d(400.))
                    .p(t().d(18.))
                    .rounded(t().r(9.))
                    .bg(rgb(t().p.overlay))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(t().fs(13.))
                            .text_color(rgb(t().p.text))
                            .child(format!("{current} 有没保存的改动")),
                    )
                    .child(
                        div()
                            .mt(t().d(6.))
                            .text_size(t().fs(10.))
                            .line_height(t().d(15.))
                            .text_color(rgb(t().p.muted))
                            .child(format!("切到 {next} 会把编辑框里的内容换掉，改动就没了（磁盘上还是旧的那版）。")),
                    )
                    .child(
                        div()
                            .mt(t().d(14.))
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("tp-save-first")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .bg(rgb(t().p.accent))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.on_accent))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.triggers.pending_path = None;
                                        this.save_trigger_file(false, window, cx);
                                    }))
                                    .child("先保存"),
                            )
                            .child(
                                div()
                                    .id("tp-discard")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.danger_soft))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.danger))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.danger_soft)))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                        this.triggers.pending_path = None;
                                        this.open_trigger_file(&name.clone(), &next.clone(), window, cx);
                                    }))
                                    .child("放弃改动"),
                            )
                            .child(
                                div()
                                    .id("tp-stay")
                                    .px(t().d(12.))
                                    .h(t().d(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.triggers.pending_path = None;
                                        cx.notify();
                                    }))
                                    .child("留在这"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn trigger_scrim(&self, _cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("trigger-scrim")
            .absolute()
            .top(t().d(56.))
            .left(t().d(214.))
            .right_0()
            .bottom_0()
            .bg(rgba(t().p.scrim))
            .into_any_element()
    }

    fn trigger_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.triggers.current().cloned() else {
            return div().into_any_element();
        };
        let (label, bg, fg) = status_of(&item);
        let name = item.name.clone();
        let archive_name = item.name.clone();
        let fires_name = item.name.clone();
        let test_name = item.name.clone();
        let refs_name = item.name.clone();
        let params: Vec<AnyElement> = item
            .params
            .iter()
            .map(|p| self.param_card(p))
            .collect();
        div()
            .absolute()
            .top(t().d(56.))
            .right_0()
            .bottom_0()
            .w(t().d(464.))
            // 面板里的空白没有 hitbox，不加这行点击会穿到下面的卡片（坑.md 59）：
            // 点「代码 ›」时卡片的 on_click 也命中，`select_trigger` 把 layer 按回 Detail，
            // 于是代码层刚打开就被盖掉 —— 看着就像按钮没反应。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .border_l(t().d(1.))
            .border_color(rgb(t().p.line))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(t().d(20.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(t().d(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(t().d(40.))
                                    .rounded(t().r(9.))
                                    .bg(rgb(tile_color(&item.name)))
                                    .text_size(t().fs(16.))
                                    .text_color(rgb(t().p.on_accent))
                                    .child(item.name.chars().next().unwrap_or('?').to_uppercase().to_string()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(t().fs(16.))
                                            .text_color(rgb(t().p.text))
                                            .child(item.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .mt(t().d(3.))
                                            .text_size(t().fs(10.5))
                                            .text_color(rgb(t().p.muted))
                                            .child(format!(
                                                "v{} · {} · 产物 {}",
                                                item.version,
                                                item.category.join(" / "),
                                                item.binary.clone().unwrap_or_else(|| item.name.clone())
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .h(t().d(19.))
                                    .px(t().d(6.))
                                    .flex()
                                    .items_center()
                                    .gap(t().d(4.))
                                    .rounded(t().r(4.))
                                    .bg(rgb(bg))
                                    .child(
                                        div()
                                            .size(t().d(5.))
                                            .rounded(t().r(2.5))
                                            .bg(rgb(fg)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(9.5))
                                            .text_color(rgb(fg))
                                            .child(label),
                                    ),
                            )
                            .child(
                                div()
                                    .id("trigger-detail-close")
                                    .size(t().d(24.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(t().r(5.))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.close_detail(cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::X)
                                            .size(t().d(14.))
                                            .text_color(rgb(t().p.muted)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .mt(t().d(11.))
                            .text_size(t().fs(12.))
                            .text_color(rgb(t().p.text_2))
                            .child(item.summary.clone()),
                    )
                    .child(
                        div()
                            .mt(t().d(12.))
                            .flex()
                            .flex_row()
                            .gap(t().d(7.))
                            .child(
                                div()
                                    .id("trigger-detail-code")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(5.))
                                    .h(t().d(26.))
                                    .px(t().d(9.))
                                    .rounded(t().r(5.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_code(&name.clone(), window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Code)
                                            .size(t().d(13.))
                                            .text_color(rgb(t().p.muted)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.text_2))
                                            .child("代码 ›"),
                                    ),
                            )
                            .child(
                                // Desk#40：试跑入口（与「代码 ›」同一排、同一个交互位；
                                // 图标是 play，因为这一颗真是「把它跑一次」而不是「看」。
                                div()
                                    .id("trigger-detail-test")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(5.))
                                    .h(t().d(26.))
                                    .px(t().d(9.))
                                    .rounded(t().r(5.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_test(&test_name.clone(), window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Play)
                                            .size(t().d(13.))
                                            .text_color(rgb(t().p.muted)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.text_2))
                                            .child("试跑 ›"),
                                    ),
                            )
                            .child(
                                // Desk#65：流水层入口（和「代码 ›」同款小按钮，图标用 list）。
                                div()
                                    .id("trigger-detail-fires")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(5.))
                                    .h(t().d(26.))
                                    .px(t().d(9.))
                                    .rounded(t().r(5.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_fires(&fires_name.clone(), cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::List)
                                            .size(t().d(13.))
                                            .text_color(rgb(t().p.muted)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.text_2))
                                            .child("流水 ›"),
                                    ),
                            )
                            // Desk#69：引用层入口（与「代码 ›」同排；图标 Link）。【820px 宽层双欄】
                            .child(
                                div()
                                    .id("trigger-detail-refs")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(5.))
                                    .h(t().d(26.))
                                    .px(t().d(9.))
                                    .rounded(t().r(5.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_refs(&refs_name.clone(), cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Link)
                                            .size(t().d(13.))
                                            .text_color(rgb(t().p.muted)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.text_2))
                                            .child("引用 ›"),
                                    ),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("trigger-archive")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(5.))
                                    .h(t().d(26.))
                                    .px(t().d(9.))
                                    .rounded(t().r(5.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.danger_soft))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.danger_soft)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ask_archive(&archive_name.clone(), window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Archive)
                                            .size(t().d(13.))
                                            .text_color(rgb(t().p.danger)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.danger))
                                            .child("归档"),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .id("trigger-detail-scroll")
                    .flex_1()
                    .min_h(t().d(0.))
                    .overflow_y_scroll()
                    .child(detail_section_action(
                        "类别",
                        div()
                            .id("trigger-cat-edit")
                            .flex()
                            .items_center()
                            .h(t().d(18.))
                            .px(t().d(6.))
                            .rounded(t().r(4.))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.text_2))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(name) = this.triggers.selected.clone() else {
                                    return;
                                };
                                this.cat_pick_open(&name, window, cx);
                            }))
                            .child("编辑")
                            .into_any_element(),
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(t().d(5.))
                            .children(item.category.iter().map(|c| {
                                div()
                                    .h(t().d(19.))
                                    .px(t().d(6.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(4.))
                                    .bg(rgb(t().p.surface))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(c.clone())
                            }))
                            .when(item.category.is_empty(), |el| {
                                el.child(
                                    div()
                                        .h(t().d(19.))
                                        .px(t().d(6.))
                                        .flex()
                                        .items_center()
                                        .rounded(t().r(4.))
                                        .text_size(t().fs(10.5))
                                        .text_color(rgb(t().p.faint))
                                        .child("未分类"),
                                )
                            })
                            .into_any_element(),
                    ))
                    .child(detail_section(
                        "清单 · nous.json",
                        div()
                            .flex()
                            .flex_col()
                            .children(vec![
                                kv("版本", item.version.clone()),
                                kv("产物名", item.binary.clone().unwrap_or_else(|| item.name.clone())),
                                kv("目录", format!("{}/", item.name)),
                                kv("语言", "Rust · 独立项目".into()),
                            ])
                            .into_any_element(),
                    ))
                    .child(detail_section("参数", div().flex().flex_col().gap(t().d(6.)).children(params).into_any_element()))
                    // Desk#69：引用只在面板里留**一行概览**（左正向 / 右反向都在 820px 宽层里）。
                    // 入口只有一个：头部那颗「引用 ›」。
                    .child(self.trigger_refs_summary(&item, cx))
                    // Desk#65：流水只在面板里留**一行概要** + 打开层，不长第二份表
                    // （二稿被否的教训：两处同构、滚动位置不共享）。
                    .child(self.trigger_fires_summary(&item, cx))
                    // Desk#37：发布历史 + 一键回滚（demo B：紧凑表 + 底部操作条 + 确认屏）。
                    // 拉不到 / 模块没开时 `history_block` 返回 None，这一节整块不画。
                    .children(self.trigger_history_block(&item, cx))
                    .child(detail_section(
                        "仓库",
                        div()
                            .flex()
                            .flex_col()
                            .children(vec![
                                kv("发布", if item.tracked { "已进 HEAD".into() } else { "未发布 · HEAD 里没有".into() }),
                                kv("改动", if item.dirty { format!("{} 个文件没提交", item.dirty_files) } else { "没有".into() }),
                                kv("同步", "清单 8 秒内自动推；代码要发布".into()),
                            ])
                            .into_any_element(),
                    ))
                    .child(detail_section(
                        "发布检查",
                        div()
                            .flex()
                            .flex_col()
                            .children(vec![
                                kv("cargo check", if item.dirty { "有改动，发布时才会跑".into() } else { "上次发布已通过".into() }),
                                kv("产物", format!("target/debug/{}", item.binary.clone().unwrap_or_else(|| item.name.clone()))),
                            ])
                            .into_any_element(),
                    )),
            )
            .into_any_element()
    }

    fn param_card(&self, p: &TriggerParam) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .p(t().d(9.))
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(7.))
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text))
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child(p.kind.clone()),
                    )
                    .children(p.required.then(|| {
                        div()
                            .h(t().d(16.))
                            .px(t().d(4.))
                            .flex()
                            .items_center()
                            .rounded(t().r(3.))
                            .bg(rgb(t().p.warn_soft))
                            .text_size(t().fs(9.))
                            .text_color(rgb(t().p.warn))
                            .child("必填")
                    }))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child(p.title().to_string()),
                    ),
            )
            .children(p.help.as_ref().filter(|h| !h.is_empty()).map(|h| {
                div()
                    .mt(t().d(5.))
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child(h.clone())
            }))
            // 1B：default / options 用左标签右值的对齐轴 —— 跟向导里填的
            // 是同一份数据，填了就能在这里看到（原来详情页只显示 name/type/required/help）。
            .children(
                (!p.options.is_empty() || p.default.is_some()).then(|| {
                    div()
                        .mt(t().d(7.))
                        .pt(t().d(7.))
                        .border_t(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .flex()
                        .flex_col()
                        .gap(t().d(3.))
                        .children(
                            p.options
                                .iter()
                                .map(|o| param_meta_row("选项", o.clone(), true))
                                .collect::<Vec<_>>(),
                        )
                        .children(
                            p.default
                                .as_ref()
                                .map(|d| param_meta_row("默认", json_scalar_text(d), true))
                                .into_iter()
                                .collect::<Vec<_>>(),
                        )
                }),
            )
            .into_any_element()
    }

    /// Desk#37 · 「发布历史」一节（demo B 原样：紧凑表 + 底部操作条 + 确认屏）。
    ///
    /// 三种态只占同一个位置：表 / 确认屏 / 回滚中 —— 切换时底下的表和版本号都不重置
    /// （失败回到确认屏，人还得看着那句话决定下一步）。
    /// 返回 `None` = 这一节现在不该存在（没拉到 / 拉失败 / 模块没开）—— 静默收起，
    /// 不灰整页：历史是附加信息，没它照样能看参数和仓库。
    fn trigger_history_block(
        &self,
        item: &TriggerItem,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let h = &self.triggers.history;
        // 没拉到 / 拉失败 / 表还是上一个触发器的：这一节不画。
        h.data.as_ref()?;
        if h.for_name.as_deref() != Some(item.name.as_str()) {
            return None;
        }
        let rows = h.rows(&item.version);
        let title = format!("发布历史 · {}", rows.len());

        // ── 回滚中：脉动 + 「已用 Ns」+ 那一行五步（不假装进度帧）。
        if h.busy {
            let secs = h.elapsed_secs().unwrap_or(0);
            let target = h
                .target()
                .map(|e| format!("v{}", e.version))
                .unwrap_or_default();
            return Some(detail_section(
                &title,
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(8.))
                    .p(t().d(10.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .child(
                        // 「在等」这个信号必须有（否则看着像卡死）。GPUI 里没有现成的
                        // spinner，就用一颗脉动的小方块：900ms 一轮，明暗 0.35–1.0。
                        div()
                            .flex_none()
                            .size(t().d(7.))
                            .rounded(t().r(3.5))
                            .bg(rgb(t().p.accent))
                            .with_animation(
                                ElementId::Name("trigger-rollback-busy".into()),
                                Animation::new(std::time::Duration::from_millis(900))
                                    .repeat()
                                    .with_easing(pulsating_between(0.35, 1.0)),
                                |el, delta| el.opacity(delta),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(format!(
                                "回滚到 {target} · cargo check → build → index → commit"
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .child(format!("已用 {secs}s")),
                    )
                    .into_any_element(),
            ));
        }

        // ── 确认屏：标题 + 说明行（影响面全部来自引擎回包，客户端只拼句子）+ 两颗按钮。
        if h.confirm {
            let lines = h.confirm_lines(&item.version);
            let name = item.name.clone();
            let gated = self
                .trigger_write_gate("POST", "/v1/trigger-projects/rollback")
                .is_some();
            return Some(detail_section(
                &title,
                div()
                    .flex()
                    .flex_col()
                    .p(t().d(11.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.warn))
                    .bg(rgb(t().p.warn_soft))
                    .child(
                        div()
                            .text_size(t().fs(11.5))
                            .text_color(rgb(t().p.warn))
                            .child(h.confirm_title(&name, &item.version)),
                    )
                    .children(lines.into_iter().map(|l| {
                        div()
                            .mt(t().d(4.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(l)
                    }))
                    // Desk#69：「谁受影响」用**同一份反向清单**（组合 / 传的参数 / 回滚后）。
                    // 确认屏下手之前引擎还没算过这次变更（`affected` 要回包才有），
                    // 所以第三列是引擎 current 的状况 + 一句「回滚后要回包才知道」。
                    // **名单没到就说没到**：不拿空表冒充「没人用」（`坑.md` 同款：0 不是答案）。
                    .child({
                        use crate::trigger_refs::ConfirmImpact;
                        let shell = |body: AnyElement| {
                            div()
                                .mt(t().d(9.))
                                .flex()
                                .flex_col()
                                .gap(t().d(5.))
                                .child(body)
                        };
                        match crate::trigger_refs::confirm_impact(
                            self.triggers.refs.uses(&item.name).as_deref(),
                        ) {
                            ConfirmImpact::Table(table) => shell(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(t().d(5.))
                                    .child(
                                        div()
                                            .text_size(t().fs(9.5))
                                            .text_color(rgb(t().p.muted))
                                            .child(format!(
                                                "谁受影响 · {}",
                                                table.source.tag()
                                            )),
                                    )
                                    .child(impact_table(&table))
                                    .into_any_element(),
                            ),
                            ConfirmImpact::NotLoaded => shell(
                                div()
                                    .text_size(t().fs(9.5))
                                    .line_height(t().d(14.))
                                    .text_color(rgb(t().p.muted))
                                    .child(match self.triggers.refs.error_text() {
                                        Some(err) => format!(
                                            "{err} —— 谁会被这次回滚弄坏，现在说不准。"
                                        ),
                                        None => "组合名单还没拿到 —— 谁会被这次回滚弄坏，现在说不准。"
                                            .to_string(),
                                    })
                                    .into_any_element(),
                            ),
                        }
                    })
                    // 引擎原文（404 / 409）：直接贴，不美化、不翻译。
                    .children(h.err.clone().map(|e| {
                        div()
                            .mt(t().d(8.))
                            .p(t().d(7.))
                            .rounded(t().r(5.))
                            .bg(rgb(t().p.danger_soft))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.danger))
                            .child(e)
                    }))
                    .child(
                        div()
                            .mt(t().d(9.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(t().d(7.))
                            .child(
                                div()
                                    .id("trigger-rollback-confirm")
                                    .flex()
                                    .items_center()
                                    .gap(t().d(5.))
                                    .h(t().d(22.))
                                    .px(t().d(8.))
                                    .rounded(t().r(4.))
                                    .bg(rgb(if gated { t().p.disabled } else { t().p.accent }))
                                    .when(!gated, |el| {
                                        el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                            this.rollback_trigger(cx);
                                        }))
                                    })
                                    .child(
                                        Icon::new(IconName::RefreshCw)
                                            .size(t().d(11.))
                                            .text_color(rgb(t().p.on_accent)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(10.5))
                                            .text_color(rgb(t().p.on_accent))
                                            .child("确认回滚（不可撤销）"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("trigger-rollback-cancel")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .h(t().d(22.))
                                    .px(t().d(8.))
                                    .rounded(t().r(4.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.triggers.history.cancel();
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(t().fs(10.5))
                                            .text_color(rgb(t().p.text_2))
                                            .child("取消"),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ));
        }

        // ── 表：`VER | 摘要 | 提交 | 时间` 四列，点一行选中（不执行）。
        let table = if rows.is_empty() {
            div()
                .py(t().d(8.))
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .child("还没有发布过")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .overflow_hidden()
                .child(
                    // 表头：小号、淡色 —— 只做对齐参照，不占眼睛。
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(t().d(8.))
                        .px(t().d(10.))
                        .py(t().d(6.))
                        .bg(rgb(t().p.panel_alt))
                        .border_b(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .child(
                            div()
                                .w(t().d(34.))
                                .flex_none()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.faint))
                                .child("VER"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.faint))
                                .child("摘要"),
                        )
                        .child(
                            div()
                                .w(t().d(42.))
                                .flex_none()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.faint))
                                .child("提交"),
                        )
                        .child(
                            div()
                                .w(t().d(56.))
                                .flex_none()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.faint))
                                .child("时间"),
                        ),
                )
                .children(rows.iter().enumerate().map(|(i, r)| {
                    let selected = h.sel == Some(i);
                    let current = r.current;
                    div()
                        .id(ElementId::Name(format!("trigger-hist-{}", r.version).into()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(t().d(8.))
                        .px(t().d(10.))
                        .py(t().d(7.))
                        .border_b(t().d(1.))
                        .border_color(rgb(t().p.line_soft))
                        .cursor_pointer()
                        .when(selected, |el| el.bg(rgb(t().p.accent_soft)))
                        .when(!selected, |el| el.hover(|h| h.bg(rgb(t().p.hover))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.triggers.history.select(i);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(t().d(34.))
                                .flex_none()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(if current { t().p.accent_fg } else { t().p.text }))
                                .child(r.label.clone()),
                        )
                        // 当前版徽标：白底 + accent 边，不抢版本号的位。
                        .children(current.then(|| {
                            div()
                                .flex_none()
                                .h(t().d(15.))
                                .px(t().d(4.))
                                .flex()
                                .items_center()
                                .rounded(t().r(3.))
                                .bg(rgb(t().p.panel))
                                .border(t().d(1.))
                                .border_color(rgb(t().p.accent))
                                .text_size(t().fs(8.5))
                                .text_color(rgb(t().p.accent_fg))
                                .child("当前")
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(t().d(0.))
                                .flex()
                                .flex_col()
                                .gap(t().d(2.))
                                .child(
                                    div()
                                        .text_size(t().fs(10.5))
                                        .text_color(rgb(t().p.muted))
                                        .whitespace_nowrap()
                                        .text_overflow(TextOverflow::Truncate("…".into()))
                                        .child(r.summary.clone()),
                                )
                                // 机器算的参数 diff：跟 summary 里人写的那句是两条证据。
                                .children(r.delta.clone().map(|d| {
                                    div()
                                        .text_size(t().fs(9.))
                                        .text_color(rgb(t().p.faint))
                                        .child(d)
                                })),
                        )
                        .child(
                            div()
                                .w(t().d(42.))
                                .flex_none()
                                .font_family("JetBrainsMono")
                                .text_size(t().fs(9.5))
                                .text_color(rgb(t().p.faint))
                                .child(r.commit.clone()),
                        )
                        .child(
                            div()
                                .w(t().d(56.))
                                .flex_none()
                                .font_family("JetBrainsMono")
                                .text_size(t().fs(9.5))
                                .text_color(rgb(t().p.faint))
                                .child(r.time.clone()),
                        )
                }))
                .into_any_element()
        };

        // ── 底部操作条：选中才浮出（选中不执行）。
        let bar = h.sel.and_then(|i| rows.get(i)).map(|r| {
            // 选中的就是当前版 → 没有可退的（判定只有 `History::actionable` 一处）。
            let actionable = h.actionable(&item.version);
            let gated = self
                .trigger_write_gate("POST", "/v1/trigger-projects/rollback")
                .is_some();
            let label = r.label.clone();
            div()
                .mt(t().d(9.))
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(8.))
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.accent))
                .bg(rgb(t().p.accent_soft))
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.accent_fg))
                        .whitespace_nowrap()
                        .text_overflow(TextOverflow::Truncate("…".into()))
                        .child(format!("已选 {label} · {}", r.summary)),
                )
                .when(actionable, |el| {
                    el.child(
                        div()
                            .id("trigger-rollback-ask")
                            .flex_none()
                            .flex()
                            .items_center()
                            .h(t().d(22.))
                            .px(t().d(8.))
                            .rounded(t().r(4.))
                            .bg(rgb(if gated { t().p.disabled } else { t().p.accent }))
                            .when(!gated, |el| {
                                el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                    this.triggers.history.ask();
                                    cx.notify();
                                }))
                            })
                            .child(
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.on_accent))
                                    .child("回滚到这一版"),
                            ),
                    )
                })
                .when(!actionable, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child("已经是当前版"),
                    )
                })
        });

        Some(detail_section(
            &title,
            div()
                .flex()
                .flex_col()
                .child(table)
                .children(bar)
                .into_any_element(),
        ))
    }
}

/// 参数卡里一行「左标签 · 右值」：标签右对齐成一条轴（与主内容轴对齐）。
fn param_meta_row(label: &str, value: String, accent: bool) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(t().d(10.))
        .child(
            div()
                .w(t().d(30.))
                .flex_none()
                .text_align(gpui::TextAlign::Right)
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.muted))
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(10.))
                .text_color(rgb(if accent { t().p.accent_fg } else { t().p.text_2 }))
                .child(value),
        )
        .into_any_element()
}

/// serde_json::Value 显示成一行短文本：标量取原值，复合类型是紧凑 JSON。
fn json_scalar_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => "null".into(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn tile_color(name: &str) -> u32 {
    // 浅色皮用深色头像，深色皮必须提亮 —— 否则 mono / amber 下头像是一团黑。
    const LIGHT: [u32; 6] = [0x1f6f5c, 0x4b5d7a, 0x7a5b32, 0x6b4b6f, 0x3f6b7a, 0x7a4b4b];
    const DARK: [u32; 6] = [0x3a9a82, 0x7189b0, 0xa8874f, 0x95739a, 0x5f97a8, 0xa86f6f];
    let mut h: u32 = 0;
    for ch in name.chars() {
        h = h.wrapping_mul(31).wrapping_add(ch as u32);
    }
    let palette = if is_dark(t().p.panel) { &DARK } else { &LIGHT };
    palette[(h as usize) % palette.len()]
}

fn is_dark(color: u32) -> bool {
    let r = (color >> 16) & 0xff;
    let g = (color >> 8) & 0xff;
    let b = color & 0xff;
    (r * 299 + g * 587 + b * 114) / 1000 < 128
}

fn detail_section(title: &str, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .px(t().d(20.))
        .py(t().d(14.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .mb(t().d(8.))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.text_2))
                .child(title.to_string()),
        )
        .child(body)
        .into_any_element()
}

/// 带一个右侧小动作的分区（现在只有「类别 · 编辑」用）。
fn detail_section_action(title: &str, action: AnyElement, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .px(t().d(20.))
        .py(t().d(14.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .mb(t().d(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(8.))
                .child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.text_2))
                        .child(title.to_string()),
                )
                .child(div().flex_1())
                .child(action),
        )
        .child(body)
        .into_any_element()
}

/// 流水表格的一列（`fixed` 给宽度，`flex` 占剩下的 —— 参数列就是它）。
fn fires_col(label: &str, width: f32, fixed: bool) -> AnyElement {
    let mut cell = div()
        .flex_none()
        .text_size(t().fs(9.))
        .text_color(rgb(t().p.faint))
        .child(label.to_string());
    if fixed {
        cell = cell.w(t().d(width));
    } else {
        cell = cell.flex_1().min_w(t().d(0.));
    }
    cell.into_any_element()
}

/// 展开块里的一行 `key  value`：key 固定宽度对齐，value 整段平铺。
fn fires_kv(key: &str, value: String, bad: bool) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(t().d(10.))
        .child(
            div()
                .w(t().d(64.))
                .flex_none()
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.faint))
                .child(key.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(9.5))
                .line_height(t().d(17.))
                .text_color(rgb(if bad { t().p.danger } else { t().p.text_2 }))
                .child(value),
        )
        .into_any_element()
}

/// 状态点的颜色：与状态机共用一套语义（成 / 跳过 / 坏 / 跑着）。
fn fires_state_color(state: &str) -> u32 {
    match state {
        "done" => t().p.ok_fg,
        "skipped" => t().p.muted,
        "orphaned" => t().p.danger,
        "pending" => t().p.warn,
        _ => t().p.faint,
    }
}

/// 试跑层的段标签（`事件` / `参数` / `输出`）：小字、淡、不抢视线。
fn test_label(text: &str) -> AnyElement {
    div()
        .text_size(t().fs(9.5))
        .text_color(rgb(t().p.faint))
        .child(text.to_string())
        .into_any_element()
}

/// 试跑右栏的一格：`STDOUT` / `STDERR` / `RESULT` + 右上角元信息 + 等宽正文。
///
/// `bad` = 失败那一格（红边 / 红标题 / 淡红底），不是「红就代表错」—— STDOUT 里
/// 出现 `error` 字样也是正常的。
fn test_box(title: &str, meta: Option<String>, body: String, bad: bool) -> AnyElement {
    let fg = if bad { t().p.danger } else { t().p.muted };
    let body = if body.trim().is_empty() {
        "（空）".to_string()
    } else {
        body
    };
    div()
        .flex()
        .flex_col()
        .rounded(t().r(7.))
        .border(t().d(1.))
        .border_color(rgb(if bad { t().p.danger_soft } else { t().p.line }))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(7.))
                .h(t().d(24.))
                .px(t().d(10.))
                .bg(rgb(t().p.surface))
                .border_b(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .child(
                    div()
                        .font_family("JetBrainsMono")
                        .text_size(t().fs(9.))
                        .text_color(rgb(fg))
                        .child(title.to_string()),
                )
                .children(meta.map(|meta| {
                    div()
                        .ml_auto()
                        .font_family("JetBrainsMono")
                        .text_size(t().fs(9.))
                        .text_color(rgb(if bad { t().p.danger } else { t().p.ok_fg }))
                        .child(meta)
                        .into_any_element()
                })),
        )
        .child(
            div()
                .p(t().d(9.))
                .font_family("JetBrainsMono")
                .text_size(t().fs(10.))
                .line_height(t().d(17.))
                .text_color(rgb(if bad { t().p.danger } else { t().p.text_2 }))
                .whitespace_normal()
                .child(body),
        )
        .into_any_element()
}

/// 结果那一行：成 = 淡绿底，败 / 没跑成 = 淡红底。
fn test_verdict(ok: bool, text: &str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t().d(6.))
        .h(t().d(22.))
        .px(t().d(8.))
        .rounded(t().r(5.))
        .bg(rgb(if ok { t().p.accent_soft } else { t().p.danger_soft }))
        .child(
            div()
                .text_size(t().fs(9.5))
                .text_color(rgb(if ok { t().p.ok_fg } else { t().p.danger }))
                .child(text.to_string()),
        )
        .into_any_element()
}

fn kv(key: &str, value: String) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .gap(t().d(10.))
        .py(t().d(3.))
        .child(
            div()
                .w(t().d(78.))
                .flex_none()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.muted))
                .child(key.to_string()),
        )
        .child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.text_2))
                .child(value),
        )
        .into_any_element()
}

// ── 引用层的几个小组件（Desk#69）──────────────────────────────────────

/// 小节头上那枚灰 chip：`正向` / `反向` / 组合数。
fn refs_tag(text: &str) -> AnyElement {
    div()
        .h(t().d(17.))
        .px(t().d(5.))
        .flex()
        .items_center()
        .rounded(t().r(4.))
        .bg(rgb(t().p.line_soft))
        .text_size(t().fs(9.))
        .text_color(rgb(t().p.muted))
        .child(text.to_string())
        .into_any_element()
}

/// 左欄的一格：标题 + 值 + 一行说明（说明可以没有）。
fn refs_kv(label: &str, value: AnyElement, note: Option<String>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .child(
            div()
                .text_size(t().fs(9.5))
                .text_color(rgb(t().p.faint))
                .child(label.to_string()),
        )
        .child(value)
        .children(note.map(|n| {
            div()
                .text_size(t().fs(9.5))
                .line_height(t().d(15.))
                .text_color(rgb(t().p.faint))
                .child(n)
        }))
        .into_any_element()
}

/// `firesAllowedBy` 的一个 actor chip：原文一字不改，只看 kind 上色。
fn refs_actor_chip(actor: &crate::trigger_refs::Actor) -> AnyElement {
    use crate::trigger_refs::ActorTone;
    let (bg, fg) = match actor.tone() {
        ActorTone::System => (t().p.surface, t().p.text_2),
        ActorTone::Agent => (t().p.accent_soft, t().p.accent_fg),
        ActorTone::Human => (t().p.hover, t().p.ok_fg),
        ActorTone::Other => (t().p.line_soft, t().p.muted),
    };
    div()
        .h(t().d(19.))
        .px(t().d(6.))
        .flex()
        .items_center()
        .gap(t().d(4.))
        .rounded(t().r(4.))
        .bg(rgb(bg))
        .child(div().size(t().d(5.)).rounded(t().r(2.5)).bg(rgb(fg)))
        .child(
            div()
                .text_size(t().fs(9.5))
                .text_color(rgb(fg))
                .child(actor.raw.clone()),
        )
        .into_any_element()
}

/// 反向行的状态徽标：字就是 `State::label`，颜色只区分「可跑 / 关着 / 跑不起来」。
fn refs_state_pill(state: crate::trigger_refs::State) -> AnyElement {
    use crate::trigger_refs::State;
    let (bg, fg) = match state {
        State::Running => (t().p.line_soft, t().p.ok_fg),
        State::Off => (t().p.hover, t().p.muted),
        State::Broken => (t().p.danger_soft, t().p.danger),
    };
    div()
        .h(t().d(18.))
        .flex_none()
        .px(t().d(6.))
        .flex()
        .items_center()
        .rounded(t().r(4.))
        .bg(rgb(bg))
        .text_size(t().fs(9.5))
        .text_color(rgb(fg))
        .child(state.label().to_string())
        .into_any_element()
}

/// 右欄还没数据时的占位（一句灰字，不是空白）。
fn refs_placeholder(text: &str) -> AnyElement {
    div()
        .px(t().d(18.))
        .py(t().d(10.))
        .text_size(t().fs(10.5))
        .text_color(rgb(t().p.faint))
        .child(text.to_string())
        .into_any_element()
}

/// 左欄最后一行「目标」。
///
/// `/v1/trigger-projects` 的每条**没有** target 这一格（Nous#117 只补了 `templateRef` /
/// `firesAllowedBy`）。引擎以后补了就从 `extra` 原样读（未知字段本来就透传）；
/// 没补就写引擎的行为事实：一次点火一条新会话，血缘记在 `origins` 里（`trigger:<code>`）。
fn refs_target(item: &TriggerItem) -> (String, String) {
    if let Some(session) = item
        .extra
        .get("session")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return (
            format!("指定会话 {session}"),
            "这一条固定往那条会话里投，不新开。".to_string(),
        );
    }
    (
        format!("新会话（trigger:{}）", item.name),
        "每次点火开一条新会话，血缘记在 origins。".to_string(),
    )
}

impl Desktop {
    // ── 触发流水（Desk#65，demo E）──────────────────────────────────

    /// 详情面板里那一节：**只有一行概要 + 打开层**，不长第二份表。
    ///
    /// 数据不一定拉过（人还没点过「流水 ›」）：那就先显示「去看看」——
    /// 不在面板里另发一个请求（进面板就为一行概要拉一页账，不值）。
    fn trigger_fires_summary(&self, item: &TriggerItem, cx: &mut Context<Self>) -> AnyElement {
        let f = &self.triggers.fires;
        let mine = f.name.as_deref() == Some(item.name.as_str());
        let body: AnyElement = if !mine {
            div()
                .text_size(t().fs(10.5))
                .line_height(t().d(16.))
                .text_color(rgb(t().p.muted))
                .child("账本在引擎 fires 表 · 点开看这条被敲过几次")
                .into_any_element()
        } else if f.loading {
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.muted))
                .child("正在读账本…")
                .into_any_element()
        } else if let Some(err) = &f.error {
            div()
                .text_size(t().fs(10.5))
                .line_height(t().d(16.))
                .text_color(rgb(t().p.danger))
                .child(err.clone())
                .into_any_element()
        } else if let Some(line) = f.latest_line() {
            let broken = f.counts.orphaned > 0;
            div()
                .flex()
                .flex_col()
                .gap(t().d(2.))
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.text_2))
                        .whitespace_nowrap()
                        .text_overflow(TextOverflow::Truncate("…".into()))
                        .child(line),
                )
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(if broken { t().p.danger } else { t().p.muted }))
                        .child(if broken {
                            format!("{}（共 {} 条）", f.broken_line(), f.counts.total())
                        } else {
                            format!("共 {} 条 · 没有坏的", f.counts.total())
                        }),
                )
                .into_any_element()
        } else {
            div()
                .text_size(t().fs(10.5))
                .line_height(t().d(16.))
                .text_color(rgb(t().p.faint))
                .child(crate::trigger_fires::EMPTY_TEXT)
                .into_any_element()
        };
        let name = item.name.clone();
        let gated = self
            .trigger_write_gate("GET", "/v1/triggers/{code}/fires")
            .is_some();
        detail_section(
            "触发流水",
            div()
                .flex()
                .flex_col()
                .gap(t().d(7.))
                .child(body)
                .child(
                    div()
                        .id("trigger-fires-open")
                        .flex()
                        .items_center()
                        .gap(t().d(4.))
                        .h(t().d(22.))
                        .px(t().d(8.))
                        .rounded(t().r(4.))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .when(!gated, |el| {
                            el.cursor_pointer()
                                .hover(|h| h.bg(rgb(t().p.hover)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_fires(&name.clone(), cx);
                                }))
                        })
                        .child(
                            Icon::new(IconName::List)
                                .size(t().d(11.))
                                .text_color(rgb(if gated { t().p.disabled } else { t().p.muted })),
                        )
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(if gated { t().p.disabled } else { t().p.text_2 }))
                                .child("打开流水层 ›"),
                        ),
                )
                .into_any_element(),
        )
    }

    // ── 引用（Desk#69，demo B：概览一行 + 820 宽层双欄）────────────

    /// 详情面板里那一行概览：`被 3 个组合用 · 模板 preset / daily · 点火 system/human`。
    ///
    /// 面板里**只有这一行**：464px 摆不下组合名 + 参数，铺开就是每行都被截断
    /// （decisions.md 2026-12-04）。入口也只有头部那颗「引用 ›」（同一个动作不进两个按钮）。
    fn trigger_refs_summary(&self, item: &TriggerItem, _cx: &mut Context<Self>) -> AnyElement {
        let refs = &self.triggers.refs;
        let uses = refs.uses(&item.name);
        let line = crate::trigger_refs::overview(item, uses.as_deref());
        // 名单拉不到 / 老引擎没 combos：那句降级照说，再补一句引擎原文 —— 不灰、不炸。
        let err = refs.error_text();
        detail_section(
            "引用",
            div()
                .flex()
                .flex_col()
                .gap(t().d(3.))
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .line_height(t().d(16.))
                        .text_color(rgb(t().p.text_2))
                        .child(line),
                )
                .children(err.map(|e| {
                    div()
                        .text_size(t().fs(10.))
                        .line_height(t().d(15.))
                        .text_color(rgb(t().p.faint))
                        .child(e)
                }))
                .into_any_element(),
        )
    }

    /// 820px 宽层（`top(56)`，与代码 / 试跑 / 流水同一个交互位）：左**正向** 300px、
    /// 右**反向**。引擎算的（模板 / 名单 / `problem`）左侧原样摆，Desk 不算状态。
    fn trigger_refs(&self, cx: &mut Context<Self>) -> AnyElement {
        let item = self.triggers.current().cloned();
        let name = item.as_ref().map(|i| i.name.clone()).unwrap_or_default();
        let refs = &self.triggers.refs;
        let uses = item.as_ref().and_then(|i| refs.uses(&i.name));

        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(9.))
            .h(t().d(46.))
            .px(t().d(18.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .id("trigger-refs-back")
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .h(t().d(26.))
                    .px(t().d(8.))
                    .rounded(t().r(6.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.triggers.layer = Layer::Detail;
                        cx.notify();
                    }))
                    .child(
                        Icon::new(IconName::ChevronLeft)
                            .size(t().d(13.))
                            .text_color(rgb(t().p.muted)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .child("详情"),
                    ),
            )
            .child(
                div()
                    .text_size(t().fs(12.5))
                    .text_color(rgb(t().p.text))
                    .child(format!("{name} / 引用")),
            )
            .child(div().flex_1())
            .child(
                // 这层一个字都不算：判定全在引擎。
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.faint))
                    .child("引擎算的 · 客户端只摆"),
            );

        let body = div()
            .flex_1()
            .min_h(t().d(0.))
            .flex()
            .flex_row()
            .child(self.refs_forward(item.as_ref(), cx))
            .child(self.refs_reverse(uses.as_deref(), cx));

        div()
            .absolute()
            .top(t().d(56.))
            .right_0()
            .bottom_0()
            .w(t().d(820.))
            // 浮层要挡住下层（`坑.md` 59：层里的空白没 hitbox，不加这行点击会穿过去）。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .border_l(t().d(1.))
            .border_color(rgb(t().p.line))
            .shadow_lg()
            .child(head)
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(30.))
                    .px(t().d(18.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .child(crate::trigger_refs::HINT_TEXT),
                    ),
            )
            .into_any_element()
    }

    /// 左欄（300px）：模板 ref / `firesAllowedBy` 逐个 chip / 目标。
    ///
    /// 引擎没给的那几格写「引擎没给」并保留行位 —— 老引擎不把左欄画成空白。
    fn refs_forward(&self, item: Option<&TriggerItem>, _cx: &mut Context<Self>) -> AnyElement {
        let template = item
            .and_then(|i| i.template_ref.as_ref())
            .map(|t| t.label())
            .filter(|s| !s.is_empty());
        let chips: Vec<AnyElement> = item
            .map(|i| {
                crate::trigger_refs::actors(&i.fires_allowed_by)
                    .iter()
                    .map(refs_actor_chip)
                    .collect()
            })
            .unwrap_or_default();
        let (target, target_note) = match item {
            Some(i) => refs_target(i),
            None => ("—".to_string(), String::new()),
        };
        let missing = || {
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.faint))
                .child(crate::trigger_refs::NO_FORWARD)
                .into_any_element()
        };

        div()
            .id("trigger-refs-forward")
            .w(t().d(300.))
            .flex_none()
            .h_full()
            .min_h(t().d(0.))
            .overflow_y_scroll()
            .border_r(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(6.))
                    .px(t().d(18.))
                    .pt(t().d(14.))
                    .pb(t().d(4.))
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child("钉在哪"),
                    )
                    .child(refs_tag("正向")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(12.))
                    .px(t().d(18.))
                    .py(t().d(8.))
                    .child(refs_kv(
                        "模板 ref",
                        template.clone().map(|label| {
                            div()
                                .text_size(t().fs(12.))
                                .text_color(rgb(t().p.text))
                                .child(label)
                                .into_any_element()
                        }).unwrap_or_else(missing),
                        Some("渲染时只替换 {{code}} / {{fire_at}}。".to_string()),
                    ))
                    .child(refs_kv(
                        "谁点火（firesAllowedBy）",
                        if chips.is_empty() {
                            missing()
                        } else {
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap(t().d(4.))
                                .children(chips)
                                .into_any_element()
                        },
                        Some("不在名单里的 actor 点火会被引擎拒（fire-denied），Desk 不判。".to_string()),
                    ))
                    .child(refs_kv(
                        "目标",
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .child(target)
                            .into_any_element(),
                        (!target_note.is_empty()).then_some(target_note),
                    )),
            )
            .into_any_element()
    }

    /// 右欄（flex 1）：反向清单（谁钉着这个触发器）。
    ///
    /// 数据是 `Refs::uses` 的纯投影：引擎顺序原样、坏了的行黄底 + 原因。
    /// 名单没到 / 拉不到就明说（「正在读」/ 引擎原文 + 重拉），**不画成「没人用」**。
    fn refs_reverse(&self, uses: Option<&[crate::trigger_refs::Use]>, cx: &mut Context<Self>) -> AnyElement {
        let refs = &self.triggers.refs;
        let count = uses.map(|u| u.len()).unwrap_or(0);

        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(6.))
            .px(t().d(18.))
            .pt(t().d(14.))
            .pb(t().d(4.))
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.muted))
                    .child("谁在用"),
            )
            .when(uses.is_some(), |el| el.child(refs_tag(&count.to_string())))
            .child(div().flex_1())
            .when(uses.is_some_and(|u| !u.is_empty()), |el| {
                el.child(
                    div()
                        .text_size(t().fs(9.))
                        .text_color(rgb(t().p.faint))
                        .child("点一行去组合"),
                )
            });

        let list: AnyElement = if let Some(uses) = uses {
            if uses.is_empty() {
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(6.))
                    .px(t().d(18.))
                    .py(t().d(10.))
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .line_height(t().d(18.))
                            .text_color(rgb(t().p.faint))
                            .child(crate::trigger_refs::EMPTY_USES),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(uses.iter().map(|u| self.refs_use_row(u, cx)))
                    .into_any_element()
            }
        } else if refs.loading {
            refs_placeholder("正在读组合名单…")
        } else if let Some(err) = refs.error_text() {
            // 404 / 网络：引擎原文照贴 + 一颗「重新拉一次」，不假装「没人用」。
            div()
                .flex()
                .flex_col()
                .gap(t().d(8.))
                .px(t().d(18.))
                .py(t().d(10.))
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .line_height(t().d(17.))
                        .text_color(rgb(t().p.danger))
                        .child(err),
                )
                .child(
                    div()
                        .id("trigger-refs-retry")
                        .flex()
                        .items_center()
                        .h(t().d(24.))
                        .px(t().d(9.))
                        .rounded(t().r(5.))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(|this, _, _, cx| this.refs_retry(cx)))
                        .child(
                            div()
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.text_2))
                                .child("重新拉一次"),
                        ),
                )
                .into_any_element()
        } else {
            refs_placeholder("组合名单还没到")
        };

        div()
            .flex_1()
            .min_w(t().d(0.))
            .h_full()
            .min_h(t().d(0.))
            .flex()
            .flex_col()
            .child(head)
            .child(
                div()
                    .id("trigger-refs-uses")
                    .flex_1()
                    .min_h(t().d(0.))
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(30.))
                    .px(t().d(18.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .child(if uses.is_some() {
                                crate::trigger_refs::uses_hint(uses.unwrap_or(&[]))
                            } else {
                                "名单没到 — 不算「没人用」".to_string()
                            }),
                    ),
            )
            .into_any_element()
    }

    /// 反向清单的一行：名 / 参数 / 状态 / ›。坏了的行（`problem` 非空）黄底 + 原因一行。
    fn refs_use_row(&self, u: &crate::trigger_refs::Use, cx: &mut Context<Self>) -> AnyElement {
        let state = u.state();
        div()
            .id(ElementId::Name(format!("refs-use-{}", u.name).into()))
            .flex()
            .flex_col()
            .gap(t().d(2.))
            .px(t().d(18.))
            .py(t().d(7.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .when(state.bad(), |el| el.bg(rgb(t().p.warn_soft)))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(t().p.hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                // 组合页还没做（现在只有 Template 页的组合开关）。做了就把这一句换成
                // `this.open_combo(&name, cx)` —— 行已经是可点的，只差一个去处。
                this.notice("组合页还没做", false, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(10.))
                    .child(
                        div()
                            .w(t().d(150.))
                            .flex_none()
                            .text_size(t().fs(11.5))
                            .text_color(rgb(if state.bad() { t().p.warn } else { t().p.text }))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(u.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(u.params_line()),
                    )
                    .child(refs_state_pill(state))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(t().d(12.))
                            .text_color(rgb(t().p.faint)),
                    ),
            )
            .when(state.bad(), |el| {
                el.child(
                    div()
                        .pl(t().d(160.))
                        .text_size(t().fs(10.))
                        .line_height(t().d(15.))
                        .text_color(rgb(t().p.warn))
                        .child(format!(
                            "{} —— 是它自己的模板 / 引用没了，跟这个触发器无关，但删 / 改之前要知道。",
                            u.problem.trim()
                        )),
                )
            })
            .into_any_element()
    }

    /// 820px 宽层（`top(56)`，和代码 / 试跑同一个交互位）：
    /// 头部一行 + FireCounts 四格 + 筛选段 + 六列真表格 + 点行就地展开 + since 翻页。
    fn trigger_fires(&self, cx: &mut Context<Self>) -> AnyElement {
        let f = &self.triggers.fires;
        let now = crate::trigger_fires::now_ms();
        let name = f
            .name
            .clone()
            .or_else(|| self.triggers.selected.clone())
            .unwrap_or_default();

        // 头部左侧：`‹ 详情  流水 <name>  fires · 11-16 起`；右侧：`失败 2 · 最近 5 分钟前`。
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(9.))
            .h(t().d(46.))
            .px(t().d(18.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .id("trigger-fires-back")
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .h(t().d(26.))
                    .px(t().d(8.))
                    .rounded(t().r(6.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.fires_back_to_detail(cx);
                    }))
                    .child(
                        Icon::new(IconName::ChevronLeft)
                            .size(t().d(13.))
                            .text_color(rgb(t().p.muted)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .child("详情"),
                    ),
            )
            .child(
                div()
                    .text_size(t().fs(12.5))
                    .text_color(rgb(t().p.text))
                    .child(format!("流水 {name}")),
            )
            .child(
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.faint))
                    .child(f.range_line()),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(if f.counts.orphaned > 0 { t().p.danger } else { t().p.faint }))
                    .child(f.head_note(now)),
            );

        let body: AnyElement = if f.loading && f.rows.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child("正在读账本…")
                .into_any_element()
        } else if let Some(err) = f.error.clone().filter(|_| f.rows.is_empty()) {
            // 第一页拉不到：原文照贴（404 / 网络），不折成「没被敲过」。
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(t().d(8.))
                .px(t().d(40.))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.danger))
                        .child(err),
                )
                .child(
                    div()
                        .id("trigger-fires-retry")
                        .flex()
                        .items_center()
                        .h(t().d(24.))
                        .px(t().d(9.))
                        .rounded(t().r(5.))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_more_fires_after_error(cx);
                        }))
                        .child(
                            div()
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.text_2))
                                .child("重新拉一次"),
                        ),
                )
                .into_any_element()
        } else if f.rows.is_empty() {
            // 空态：面板与层同一句文案（票面钉死）。
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .px(t().d(60.))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .line_height(t().d(19.))
                        .text_color(rgb(t().p.faint))
                        .child(crate::trigger_fires::EMPTY_TEXT),
                )
                .into_any_element()
        } else {
            self.fires_table(cx)
        };

        div()
            .absolute()
            .top(t().d(56.))
            .right_0()
            .bottom_0()
            .w(t().d(820.))
            // 浮层要挡住下层：层里的空白没有 hitbox，不加这行点击会穿到卡片（坑.md 59）。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .border_l(t().d(1.))
            .border_color(rgb(t().p.line))
            .shadow_lg()
            .child(head)
            .child(body)
            .child(
                // 常驻 hint：账本是引擎的，这一层只读。
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(30.))
                    .px(t().d(18.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .child(crate::trigger_fires::HINT_TEXT),
                    ),
            )
            .into_any_element()
    }

    /// 820px 试跑宽层（`top(56)`，与代码 / 流水同一个交互位）：左栏事件 + 参数 + 运行，
    /// 右栏 STDOUT / STDERR / RESULT 常驻（demo C，`decisions.md` 2026-12-04 钉死）。
    ///
    /// 一句话分工：**左边改、右边看**。左栏不折叠（参数改完直接再跑），右栏三种态
    /// 只占同一块地方：空盒 / 跑中 / 结果 —— 来回调的时候眼不用找。
    fn trigger_test(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::trigger_test::{EMPTY, HINT, RUNNING, SUBTITLE};

        let name = self
            .triggers
            .test.name
            .clone()
            .or_else(|| self.triggers.selected.clone())
            .unwrap_or_default();
        let version = self
            .triggers
            .current()
            .map(|i| i.version.clone())
            .unwrap_or_else(|| "—".into());
        let gated = self
            .trigger_write_gate("POST", "/v1/trigger-projects/test")
            .is_some();
        let busy = self.triggers.test.busy;
        let used = self
            .triggers
            .test.started
            .map(|s| s.elapsed().as_secs())
            .unwrap_or(0);

        // ── 头部：`‹ 详情  试跑 <name>  v12 · 工作区版（不是 HEAD）`。
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(9.))
            .h(t().d(46.))
            .px(t().d(18.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .id("trigger-test-back")
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .h(t().d(26.))
                    .px(t().d(8.))
                    .rounded(t().r(6.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.close_test(cx);
                    }))
                    .child(
                        Icon::new(IconName::ChevronLeft)
                            .size(t().d(13.))
                            .text_color(rgb(t().p.muted)),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.text_2))
                            .child("详情"),
                    ),
            )
            .child(
                div()
                    .text_size(t().fs(12.5))
                    .text_color(rgb(t().p.text))
                    .child(format!("试跑 {name}")),
            )
            // 副标题写死「工作区版（不是 HEAD）」：跟发布那条 HEAD 语义对齐 ——
            // 这一层跑的是盘上刚改完的那一版，不是已发布的那一版。
            .child(
                div()
                    .font_family("JetBrainsMono")
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.faint))
                    .child(format!("v{version} · {SUBTITLE}")),
            )
            .child(div().flex_1());

        // ── 左栏：事件 JSON（假的）+ 参数取值 + 运行 + 常驻 hint。
        let event_err = self.triggers.test.event_err.clone();
        let event_block = div()
            .h(t().d(166.))
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(if event_err.is_some() { t().p.danger } else { t().p.line }))
            .bg(rgb(t().p.panel))
            .p(t().d(7.))
            .child(
                Textarea::new(&self.triggers.test.event)
                    .size_full()
                    .font_family("JetBrainsMono"),
            );

        let mut param_rows: Vec<AnyElement> = Vec::with_capacity(self.triggers.test.params.len());
        for (i, row) in self.triggers.test.params.iter().enumerate() {
            let mut line = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(8.))
                .py(t().d(3.))
                .child(
                    div()
                        .w(t().d(76.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(t().d(3.))
                        .child(
                            div()
                                .font_family("JetBrainsMono")
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.text))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(row.name.clone()),
                        )
                        // 必填给一个小点（跟向导里的参数清单同一个记号）。
                        .when(row.required, |el| {
                            el.child(
                                div()
                                    .size(t().d(4.))
                                    .flex_none()
                                    .rounded(t().r(2.))
                                    .bg(rgb(t().p.warn)),
                            )
                        }),
                );
            if row.kind == "select" {
                // 闭集：点开下拉选一项（demo 里的 `<select>`）。
                let options = row.options.clone();
                let open = self.triggers.test.select_open == Some(i);
                let face = div()
                    .id(ElementId::Name(format!("test-select-{i}").into()))
                    .w_full()
                    .h(t().d(24.))
                    .px(t().d(7.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(t().r(6.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .bg(rgb(t().p.panel))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.triggers.test.select_open = if open { None } else { Some(i) };
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(row.value.clone()),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(t().d(11.))
                            .text_color(rgb(t().p.muted)),
                    );
                let mut cell = div().relative().flex_1().min_w(t().d(0.)).child(face);
                if open && !options.is_empty() {
                    let mut items: Vec<AnyElement> = Vec::with_capacity(options.len());
                    for option in options {
                        let picked = row.value == option;
                        let face = option.clone();
                        items.push(
                            div()
                                .id(ElementId::Name(
                                    format!("test-opt-{i}-{option}").into(),
                                ))
                                .flex()
                                .items_center()
                                .h(t().d(22.))
                                .px(t().d(6.))
                                .rounded(t().r(4.))
                                .cursor_pointer()
                                .hover(|h| h.bg(rgb(t().p.hover)))
                                .when(picked, |el| el.bg(rgb(t().p.accent_soft)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(row) = this.triggers.test.params.get_mut(i) {
                                        row.value = face.clone();
                                    }
                                    this.triggers.test.select_open = None;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .text_size(t().fs(10.5))
                                        .text_color(rgb(t().p.text_2))
                                        .child(option),
                                )
                                .into_any_element(),
                        );
                    }
                    cell = cell.child(
                        div()
                            .absolute()
                            .top(t().d(26.))
                            .left_0()
                            .right_0()
                            .p(t().d(3.))
                            .rounded(t().r(6.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .bg(rgb(t().p.overlay))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .children(items),
                    );
                }
                line = line.child(cell);
            } else if let Some(input) = self.triggers.test.inputs.get(i).and_then(|s| s.as_ref())
            {
                line = line.child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .h(t().d(24.))
                        .child(Input::new(input)),
                );
            } else {
                line = line.child(div().flex_1());
            }
            if !row.note.is_empty() {
                line = line.child(
                    div()
                        .flex_none()
                        .text_size(t().fs(9.))
                        .text_color(rgb(t().p.faint))
                        .child(row.note.clone()),
                );
            }
            param_rows.push(line.into_any_element());
        }

        let run_button = div()
            .id("trigger-test-run")
            .flex()
            .items_center()
            .gap(t().d(5.))
            .h(t().d(26.))
            .px(t().d(11.))
            .rounded(t().r(6.))
            .when(!gated, |el| {
                el.bg(rgb(t().p.accent))
                    .cursor_pointer()
                    .hover(|h| h.opacity(0.88))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_trigger_test(window, cx);
                    }))
            })
            .when(gated, |el| el.bg(rgb(t().p.surface)))
            .when(busy, |el| el.opacity(0.55))
            .child(
                Icon::new(IconName::Play)
                    .size(t().d(11.))
                    .text_color(rgb(if gated { t().p.disabled } else { t().p.on_accent })),
            )
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(if gated { t().p.disabled } else { t().p.on_accent }))
                    .child(if busy { "跑中…" } else { "运行" }),
            );

        let left = div()
            .id("trigger-test-left")
            .flex_1()
            .min_w(t().d(0.))
            .flex()
            .flex_col()
            .p(t().d(14.))
            .gap(t().d(7.))
            .overflow_y_scroll()
            .border_r(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(test_label("事件 · 假的，喂进去就完"))
            .child(event_block)
            .children(event_err.map(|message| {
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.danger))
                    .child(message)
                    .into_any_element()
            }))
            .child(test_label("参数"))
            .children(param_rows)
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(9.))
                    .pt(t().d(4.))
                    .child(run_button)
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .child(HINT),
                    ),
            );

        // ── 右栏：未跑 / 跑中 / 结果 三态只占同一块地方。
        let focus_input = cx.listener(|this, _: &ClickEvent, window, cx| {
            this.triggers
                .test.event
                .update(cx, |s, cx| s.focus(window, cx));
        });
        let back_to_input = div()
            .id("trigger-test-back-to-input")
            .flex()
            .items_center()
            .h(t().d(22.))
            .px(t().d(8.))
            .rounded(t().r(5.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(t().p.hover)))
            .on_click(focus_input)
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.text_2))
                    .child("回输入改"),
            );

        let right: AnyElement = if busy {
            // 跑中：**不装进度帧**（引擎一次跑完才回话）—— 脉动 + 「已用 Ns」。
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(8.))
                .p(t().d(10.))
                .rounded(t().r(7.))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .child(
                    div()
                        .flex_none()
                        .size(t().d(7.))
                        .rounded(t().r(3.5))
                        .bg(rgb(t().p.accent))
                        .with_animation(
                            ElementId::Name("trigger-test-busy".into()),
                            Animation::new(std::time::Duration::from_millis(900))
                                .repeat()
                                .with_easing(pulsating_between(0.35, 1.0)),
                            |el, delta| el.opacity(delta),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.text_2))
                        .whitespace_nowrap()
                        .text_overflow(TextOverflow::Truncate("…".into()))
                        .child(RUNNING),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.muted))
                        .child(crate::trigger_test::used_text(used)),
                )
                .into_any_element()
        } else if let Some(err) = self.triggers.test.err.clone() {
            // 协议层的错（404 / 409 / 网络）：引擎原文照贴，不美化。
            div()
                .flex()
                .flex_col()
                .gap(t().d(8.))
                .child(test_box("STDERR", None, err, true))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(8.))
                        .child(test_verdict(false, "✗ 这一趟没跑成 · 引擎原文在上面"))
                        .child(div().flex_1())
                        .child(back_to_input),
                )
                .into_any_element()
        } else if let Some(out) = self.triggers.test.out.clone() {
            let (verdict, ok) = crate::trigger_test::verdict_line(&out);
            let mut col = div().flex().flex_col().gap(t().d(8.));
            if ok {
                col = col.child(test_box(
                    "STDOUT",
                    Some(crate::trigger_test::exit_line(&out)),
                    out.stdout.clone(),
                    false,
                ));
                // RESULT 盒有才画（`result: null` / 缺席 = 不画）。
                if let Some(result) = &out.result {
                    col = col.child(test_box(
                        "RESULT",
                        Some("JSON".into()),
                        crate::trigger_test::result_text(result),
                        false,
                    ));
                }
            } else {
                // 失败：STDERR 红盒（产物没写 stderr 就贴 stdout，别让人对着空白猜）。
                let body = if out.stderr.trim().is_empty() {
                    out.stdout.clone()
                } else {
                    out.stderr.clone()
                };
                col = col.child(test_box(
                    "STDERR",
                    Some(crate::trigger_test::exit_line(&out)),
                    body,
                    true,
                ));
            }
            div()
                .flex()
                .flex_col()
                .gap(t().d(8.))
                .child(col)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(8.))
                        .child(test_verdict(ok, verdict))
                        .child(div().flex_1())
                        .when(!ok, |el| el.child(back_to_input)),
                )
                .into_any_element()
        } else {
            // 未跑：虚线空盒 + 一句「还没跑」（票面钉死）。
            div()
                .flex()
                .items_center()
                .justify_center()
                .p(t().d(22.))
                .rounded(t().r(7.))
                // 虚线：这是「还没有东西」的占位，不是一格输出（demo C 的空盒）。
                .border_dashed()
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(EMPTY),
                )
                .into_any_element()
        };

        let right_col = div()
            .id("trigger-test-right")
            .flex_1()
            .min_w(t().d(0.))
            .flex()
            .flex_col()
            .p(t().d(14.))
            .gap(t().d(7.))
            .overflow_y_scroll()
            .child(test_label("输出"))
            .child(right);

        div()
            .absolute()
            .top(t().d(56.))
            .right_0()
            .bottom_0()
            .w(t().d(820.))
            // 浮层要挡住下层：层里的空白没有 hitbox，不加这行点击会穿到卡片（坑.md 59）。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .border_l(t().d(1.))
            .border_color(rgb(t().p.line))
            .shadow_lg()
            .child(head)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(t().d(0.))
                    .child(left)
                    .child(right_col),
            )
            .into_any_element()
    }

    /// 失败那一屏的「重新拉一次」：把这一条当第一页重拉。
    fn load_more_fires_after_error(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.triggers.fires.name.clone() else { return };
        self.triggers.fires.begin(&name);
        cx.notify();
        self.load_trigger_fires(&name, None, cx);
    }

    /// 层主体：四格 + 筛选段 + 六列表 + 翻页 / 底脚。
    fn fires_table(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::trigger_fires::{FireFilter, PAGE};
        let f = &self.triggers.fires;
        let now = crate::trigger_fires::now_ms();
        let visible = f.visible();
        let shown = visible.len();

        // FireCounts 四格：色点语义与状态机共用（成 / 跳过 / 坏 / 跑着）。
        let tiles = [
            ("成", f.counts.done, t().p.ok_fg),
            ("跳过", f.counts.skipped, t().p.muted),
            ("坏", f.counts.orphaned, t().p.danger),
            ("跑着", f.counts.pending, t().p.warn),
        ];
        let stats = div()
            .flex()
            .flex_row()
            .gap(t().d(6.))
            .children(tiles.into_iter().map(|(label, n, color)| {
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt(t().d(9.))
                    .pb(t().d(8.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .child(
                        div()
                            .text_size(t().fs(19.))
                            .text_color(rgb(color))
                            .child(n.to_string()),
                    )
                    .child(
                        div()
                            .mt(t().d(1.))
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .child(label),
                    )
            }));

        // 筛选段（全部 / 失败 / 跳过）+ 计数。**只筛已拉到的行**，不重新请求。
        let seg = div()
            .flex()
            .flex_row()
            .items_center()
            .rounded(t().r(5.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .overflow_hidden()
            .children([FireFilter::All, FireFilter::Failed, FireFilter::Skipped].into_iter().map(
                |filter| {
                    let on = f.filter == filter;
                    div()
                        .id(ElementId::Name(format!("fires-filter-{filter:?}").into()))
                        .h(t().d(22.))
                        .px(t().d(9.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .when(on, |el| el.bg(rgb(t().p.surface)))
                        .hover(|h| h.bg(rgb(t().p.hover)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.triggers.fires.filter = filter;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(if on { t().p.text } else { t().p.muted }))
                                .child(filter.label()),
                        )
                },
            ));

        let tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(6.))
            .mt(t().d(12.))
            .mb(t().d(9.))
            .child(seg)
            .child(div().flex_1())
            .child(
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.faint))
                    .child(f.tools_note()),
            );

        // 六列：状态 14 / 时间 78 / 谁 104 / 事件 210 / 参数 flex / 结果 84（照 demo E）。
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(10.))
            .px(t().d(12.))
            .py(t().d(7.))
            .bg(rgb(t().p.panel_alt))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line))
            .child(fires_col("", 14., true))
            .child(fires_col("时间", 78., true))
            .child(fires_col("谁", 104., true))
            .child(fires_col("事件", 210., true))
            .child(fires_col("参数（一眼可读）", 0., false))
            .child(fires_col("结果", 84., true));

        let rows: Vec<AnyElement> = visible
            .iter()
            .map(|row| {
                // 展开的是哪一行：筛选把它挡掉时不画展开块（否则看不见行、却看见它的详情）。
                let open_at = f.expanded_row().map(|r| r.at);
                let open = open_at == Some(row.at);
                let at = row.at;
                let color = fires_state_color(&row.state);
                let line = div()
                    .id(ElementId::Name(format!("fires-row-{at}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(10.))
                    .px(t().d(12.))
                    .py(t().d(7.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .cursor_pointer()
                    .when(open, |el| el.bg(rgb(t().p.panel_alt)))
                    .when(!open, |el| el.hover(|h| h.bg(rgb(t().p.hover))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.triggers.fires.toggle(at);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(t().d(14.))
                            .flex_none()
                            .child(
                                div()
                                    .size(t().d(7.))
                                    .rounded(t().r(3.5))
                                    .bg(rgb(color)),
                            ),
                    )
                    .child(
                        div()
                            .w(t().d(78.))
                            .flex_none()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .whitespace_nowrap()
                            .child(row.time.clone()),
                    )
                    .child(
                        div()
                            .w(t().d(104.))
                            .flex_none()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.text_2))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(row.who.clone()),
                    )
                    .child(
                        div()
                            .w(t().d(210.))
                            .flex_none()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(row.event.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.faint))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(row.arg.clone()),
                    )
                    .child(
                        div()
                            .w(t().d(84.))
                            .flex_none()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(color))
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("…".into()))
                            .child(row.res.clone()),
                    );
                let expanded = open.then(|| self.fires_expanded(row));
                div()
                    .flex()
                    .flex_col()
                    .child(line)
                    .children(expanded)
                    .into_any_element()
            })
            .collect();

        let table = div()
            .flex()
            .flex_col()
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .overflow_hidden()
            .child(header)
            .children(rows)
            .when(shown == 0, |el| {
                el.child(
                    div()
                        .py(t().d(14.))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.faint))
                        .child(format!("这一页没有{}的账", f.filter.label())),
                )
            });

        // 底部：还能拉就画按钮（带游标说明）；到头了就一行 muted 的「最早到 … · 共 N 条」。
        let footer: AnyElement = if let Some(note) = f.footer_note() {
            div()
                .mt(t().d(8.))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.faint))
                .child(note)
                .into_any_element()
        } else if f.more {
            div()
                .mt(t().d(8.))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.muted))
                .child("正在拉更早的…")
                .into_any_element()
        } else {
            let busy = f.loading;
            div()
                .mt(t().d(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(t().d(8.))
                .child(
                    div()
                        .id("fires-more")
                        .flex()
                        .items_center()
                        .h(t().d(24.))
                        .px(t().d(9.))
                        .rounded(t().r(5.))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|h| h.bg(rgb(t().p.hover)))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.load_more_fires(cx);
                                }))
                        })
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(if busy { t().p.disabled } else { t().p.text_2 }))
                                .child(format!("再拉更早 {PAGE} 条")),
                        ),
                )
                .child(
                    div()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.faint))
                        .child("since=fire_at 游标 · 翻页不重不漏"),
                )
                .into_any_element()
        };

        // 翻页失败：已有行留着，这句话贴在表下面（第一页失败走的是另一屏）。
        let warn = f
            .error
            .clone()
            .filter(|_| !f.rows.is_empty())
            .map(|e| {
                div()
                    .mt(t().d(8.))
                    .p(t().d(7.))
                    .rounded(t().r(5.))
                    .bg(rgb(t().p.danger_soft))
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.danger))
                    .child(e)
            });

        div()
            .id("trigger-fires-scroll")
            .flex_1()
            .min_h(t().d(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(t().d(22.))
            .pt(t().d(14.))
            .pb(t().d(18.))
            .child(stats)
            .child(tools)
            .child(table)
            .children(warn)
            .child(footer)
            .child(
                div()
                    .mt(t().d(6.))
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.faint))
                    .child(format!(
                        "最近一次读账 {}",
                        // 0 = 还没读到过账：写「—」，别拿 1970 年算「几万天前」。
                        if f.loaded_at == 0 {
                            "—".to_string()
                        } else {
                            crate::trigger_fires::ago(f.loaded_at, now)
                        }
                    )),
            )
            .into_any_element()
    }

    /// 点行就地展开：完整事件、参数整段 JSON、note 原文（红）、回包 / requestId。
    /// **占满层宽不折行** —— 折行的是 JSON 里的空格，不是我们加的。
    fn fires_expanded(&self, row: &crate::trigger_fires::Row) -> AnyElement {
        let entry = &row.entry;
        let bad = row.state == "orphaned";
        let mut lines: Vec<AnyElement> = Vec::new();
        lines.push(fires_kv("事件", row.event.clone(), false));
        match entry.params.as_deref() {
            Some(params) => {
                lines.push(fires_kv("参数", params.to_string(), false));
                if entry.params_truncated {
                    lines.push(fires_kv(
                        "",
                        "（引擎落库时砍过尾巴，只有前 4KB）".to_string(),
                        true,
                    ));
                }
            }
            None => lines.push(fires_kv("参数", "—".to_string(), false)),
        }
        if let Some(note) = entry.note.as_deref().filter(|n| !n.trim().is_empty()) {
            lines.push(fires_kv("note", note.to_string(), true));
        }
        // 「回包」这一格引擎还没给：状态与 note 就是它能说的全部，不编一份 JSON。
        lines.push(fires_kv(
            "状态",
            format!(
                "{}（{}）{}",
                row.label,
                row.state,
                if bad { "· 产物没跑起来" } else { "" }
            ),
            bad,
        ));
        lines.push(fires_kv(
            "requestId",
            entry
                .request_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "—".to_string()),
            false,
        ));
        div()
            .flex()
            .flex_col()
            .gap(t().d(2.))
            .px(t().d(12.))
            .pt(t().d(9.))
            .pb(t().d(11.))
            .pl(t().d(36.))
            .bg(rgb(t().p.panel_alt))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .children(lines)
            .into_any_element()
    }

    fn trigger_code(&self, cx: &mut Context<Self>) -> AnyElement {
        let code = &self.triggers.code;
        // 2B：选中态升级成「左竖条 + 底色」；diff 增删右对齐成一列；
        // 编辑态改了没保存的文件挂一个琥珀圆点（跟 git dirty 是两码事）。
        let editing_dirty = code.editing
            && code.text.read(cx).value().as_ref() != code.base.as_str();
        let file_tabs: Vec<AnyElement> = code
            .files
            .iter()
            .map(|f| {
                let path = f.path.clone();
                let on = code.path.as_deref() == Some(f.path.as_str());
                let unsaved = on && editing_dirty;
                // 右列：有增删就显示 +N −M，否则显示字节数；末尾再挂脏圆点。
                let right: AnyElement = if f.added != 0 || f.removed != 0 {
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(5.))
                        .child(
                            div()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.ok))
                                .child(format!("+{}", f.added)),
                        )
                        .child(
                            div()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.danger))
                                .child(format!("−{}", f.removed)),
                        )
                        .when(unsaved, |el| {
                            el.child(
                                div()
                                    .size(t().d(6.))
                                    .rounded(t().r(3.))
                                    .bg(rgb(t().p.accent)),
                            )
                        })
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(5.))
                        .child(
                            div()
                                .text_size(t().fs(9.))
                                .text_color(rgb(t().p.muted))
                                .child(format!("{} B", f.size)),
                        )
                        .when(unsaved, |el| {
                            el.child(
                                div()
                                    .size(t().d(6.))
                                    .rounded(t().r(3.))
                                    .bg(rgb(t().p.accent)),
                            )
                        })
                        .into_any_element()
                };
                div()
                    .id(ElementId::Name(format!("tfile-{}", f.path).into()))
                    .flex()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(27.))
                    .px(t().d(7.))
                    .rounded(t().r(5.))
                    .cursor_pointer()
                    .border_l(t().d(2.))
                    .border_color(rgba(if on { t().p.accent } else { t().p.transparent }))
                    .when(on, |el| el.bg(rgb(t().p.hover)))
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let name = this.triggers.code.name.clone().unwrap_or_default();
                        this.open_trigger_file(&name, &path.clone(), window, cx);
                    }))
                    .child(
                        Icon::new(IconName::File)
                            .size(t().d(11.))
                            .text_color(rgb(t().p.muted)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(if on { t().p.text_2 } else { t().p.muted }))
                            .child(f.path.clone()),
                    )
                    .child(right)
                    .into_any_element()
            })
            .collect();

        let body: AnyElement = if code.path.is_none() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(t().fs(12.))
                .text_color(rgb(t().p.muted))
                .child("选一个文件")
                .into_any_element()
        } else if code.diff {
            self.trigger_diff(cx)
        } else if code.editing {
            // 票面钉死：`Textarea` 不支持行内着色。编辑态只给「行号列旁的 gutter 红点」——
            // 一行一个问题，鼠标停上去看 `field: problem`。红底 / 行尾气泡只在只读回看里画。
            div()
                .id("trigger-code-editor")
                .flex()
                .flex_row()
                .flex_1()
                .min_h(t().d(0.))
                .p(t().d(10.))
                .child(self.code_gutter(cx))
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(
                            Textarea::new(&code.text)
                                .size_full()
                                .font_family("JetBrainsMono"),
                        ),
                )
                .into_any_element()
        } else {
            let text = code.text.read(cx).value().to_string();
            div()
                .id("trigger-code-readonly")
                .flex_1()
                .min_h(t().d(0.))
                .overflow_scroll()
                .p(t().d(10.))
                .child(self.code_marked(&text, cx))
                .into_any_element()
        };

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            // 同上：整块代码层也要挡，否则层里的按钮点下去还会落到下面的卡片/详情。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(8.))
                    .h(t().d(50.))
                    .px(t().d(12.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .child(
                        div()
                            .id("trigger-code-back")
                            .flex()
                            .items_center()
                            .gap(t().d(4.))
                            .h(t().d(28.))
                            .px(t().d(8.))
                            .rounded(t().r(6.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.trigger_back_to_detail(cx);
                            }))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(t().d(13.))
                                    .text_color(rgb(t().p.muted)),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .child("触发器"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(format!(
                                "{} / {}",
                                code.name.clone().unwrap_or_default(),
                                code.path.clone().unwrap_or_default()
                            )),
                    )
                    .child(div().flex_1())
                    // Desk#66：头部计数 chip（`N 错` / `校验中` / `清单没问题`）。
                    // 点一下全展开所有气泡（只读回看时才有气泡）。
                    .children(self.code_chip(cx))
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child("保存只落盘 · 发布才 commit + push"),
                    )
                    .child(
                        div()
                            .id("trigger-code-edit")
                            .flex()
                            .items_center()
                            .gap(t().d(5.))
                            .h(t().d(26.))
                            .px(t().d(9.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.triggers.code.editing = !this.triggers.code.editing;
                                // 刚进编辑态就把当前原文先校验一次（不用先敲一个字才红）。
                                if this.triggers.code.editing {
                                    this.debounce_validate(cx);
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .child(if code.editing { "只读" } else { "编辑" }),
                            ),
                    )
                    .child(
                        div()
                            .id("trigger-code-save")
                            .flex()
                            .items_center()
                            .gap(t().d(5.))
                            .h(t().d(26.))
                            .px(t().d(9.))
                            .rounded(t().r(5.))
                            .border(t().d(1.))
                            // 红态（清单不合法）：保存按钮转红边红字 —— 点下去也是拦。
                            .border_color(rgb(if code.check.phase() == crate::trigger_validate::Phase::Err {
                                t().p.danger
                            } else {
                                t().p.line
                            }))
                            .when(
                                code.check.phase() == crate::trigger_validate::Phase::Err,
                                |el| el.bg(rgb(t().p.danger_soft)),
                            )
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_trigger_file(false, window, cx);
                            }))
                            .child(
                                Icon::new(IconName::Save)
                                    .size(t().d(12.))
                                    .text_color(rgb(if code.check.phase() == crate::trigger_validate::Phase::Err {
                                        t().p.danger
                                    } else {
                                        t().p.muted
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(if code.check.phase() == crate::trigger_validate::Phase::Err {
                                        t().p.danger
                                    } else {
                                        t().p.text_2
                                    }))
                                    .child("保存"),
                            ),
                    )
                    .child(
                        div()
                            .id("trigger-code-publish-top")
                            .flex()
                            .items_center()
                            .gap(t().d(5.))
                            .h(t().d(26.))
                            .px(t().d(9.))
                            .rounded(t().r(5.))
                            .bg(rgb(if code.busy { t().p.disabled } else { t().p.accent }))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                if !this.triggers.code.busy {
                                    this.publish_trigger(window, cx);
                                }
                            }))
                            .child(
                                Icon::new(IconName::Upload)
                                    .size(t().d(12.))
                                    .text_color(rgb(t().p.on_accent)),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.on_accent))
                                    .child(if code.busy { "发布中…" } else { "发布" }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(t().d(0.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w(t().d(194.))
                            .flex_none()
                            .h_full()
                            .bg(rgb(t().p.panel_alt))
                            .border_r(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .p(t().d(8.))
                            .child(
                                div()
                                    .px(t().d(6.))
                                    .py(t().d(4.))
                                    .text_size(t().fs(9.))
                                    .text_color(rgb(t().p.muted))
                                    .child("文件"),
                            )
                            .child(
                                div()
                                    .id("trigger-files-scroll")
                                    .flex_1()
                                    .min_h(t().d(0.))
                                    .overflow_y_scroll()
                                    .children(file_tabs),
                            )
                            .children(code.notice.as_ref().map(|(text, bad)| {
                                div()
                                    .p(t().d(6.))
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(if *bad { t().p.danger } else { t().p.accent_fg }))
                                    .child(text.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(t().d(0.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(t().d(8.))
                                    .h(t().d(34.))
                                    .px(t().d(12.))
                                    .border_b(t().d(1.))
                                    .border_color(rgb(t().p.line_soft))
                                    .child(
                                        div()
                                            .text_size(t().fs(10.))
                                            .text_color(rgb(t().p.muted))
                                            .child(format!(
                                                "{} / {}",
                                                code.name.clone().unwrap_or_default(),
                                                code.path.clone().unwrap_or_default()
                                            )),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .id("trigger-diff-toggle")
                                            .h(t().d(22.))
                                            .px(t().d(8.))
                                            .flex()
                                            .items_center()
                                            .rounded(t().r(4.))
                                            .bg(rgb(if code.diff { t().p.hover } else { t().p.panel }))
                                            .border(t().d(1.))
                                            .border_color(rgb(t().p.line))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                                this.triggers.code.diff = !this.triggers.code.diff;
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .text_size(t().fs(10.))
                                                    .text_color(rgb(t().p.text_2))
                                                    .child(if code.diff { "编辑" } else { "差异" }),
                                            ),
                                    ),
                            )
                            .child(body),
                    )
                    .child(self.trigger_publish_panel(cx)),
            )
            .into_any_element()
    }

    /// 头部那枚 chip：`3 错`（红）/ `校验中`（转）/ `清单没问题`（绿，短显示后自己收）。
    ///
    /// 空闲 / 降级（老内核）时不挂任何东西 —— 编辑器零变化才是降级该有的样子。
    fn code_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::trigger_validate::{Chip, Tone};
        let check = &self.triggers.code.check;
        let chip: Chip = check.chip(std::time::Instant::now())?;
        let (fg, bg) = match chip.tone {
            Tone::Bad => (t().p.danger, t().p.danger_soft),
            Tone::Good => (t().p.accent_fg, t().p.accent_soft),
            Tone::Busy => (t().p.muted, t().p.surface),
        };
        let err = chip.tone == Tone::Bad;
        Some(
            div()
                .id("trigger-code-chip")
                .flex()
                .items_center()
                .gap(t().d(4.))
                .h(t().d(19.))
                .px(t().d(6.))
                .rounded(t().r(4.))
                .bg(rgb(bg))
                .when(err, |el| el.cursor_pointer().hover(|h| h.opacity(0.85)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if err {
                        this.triggers.code.check.toggle_expanded_all();
                        cx.notify();
                    }
                }))
                .when(chip.tone == Tone::Busy, |el| {
                    el.child(
                        Icon::new(IconName::Loader)
                            .size(t().d(10.))
                            .text_color(rgb(fg)),
                    )
                })
                .when(chip.tone == Tone::Bad, |el| {
                    el.child(
                        div()
                            .size(t().d(5.))
                            .rounded(t().r(3.))
                            .bg(rgb(fg)),
                    )
                })
                .child(
                    div()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(fg))
                        .child(chip.text.clone()),
                )
                .when(err, |el| {
                    el.child(
                        div()
                            .text_size(t().fs(9.))
                            .text_color(rgb(fg))
                            .child(if check.expanded_all() { "收起" } else { "展开" }),
                    )
                })
                .into_any_element(),
        )
    }

    /// 编辑态的行号列（`Textarea` 不支持行内着色，所以把红点画在它左边的槽里）。
    ///
    /// 行高必须跟 `Textarea` 一致（`gpui-component` 把行高写死成 `1.25rem`），
    /// 否则红点会跟正文错行 —— 那是比不标更糟的事。
    fn code_gutter(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.triggers.code.text.read(cx).value().to_string();
        let lines = text.lines().count().max(1);
        // `gpui-component` 把多行行高写死成 `1.25rem`（默认 rem = 16px → 20px，
        // 与 `composer.rs` 同一句注释对得上）。这里没有 `Window`，拿不到 `rem_size`，
        // 所以直接钉 20px —— 跟组件一致才不错行。
        let row_h = gpui_kit::px(20.);
        // 编辑器上下内边距（`Size::Medium`：`input_py` = 8px）+ 容器 10px。
        let top = t().d(10.) + t().d(8.);
        let mut col = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(t().d(46.))
            .pt(top)
            .border_r(t().d(1.))
            .border_color(rgb(t().p.line_soft));
        for n in 1..=lines {
            let issue = self.triggers.code.check.issue_at(n);
            let hint = issue
                .map(|i| crate::trigger_validate::bubble_text(i, true))
                .unwrap_or_default();
            let bad = issue.is_some();
            col = col.child(
                div()
                    .id(ElementId::Name(format!("trigger-gutter-{n}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(t().d(5.))
                    .h(row_h)
                    .pr(t().d(7.))
                    .text_size(t().fs(9.5))
                    .text_color(rgb(if bad { t().p.danger } else { t().p.muted }))
                    // 红点上鼠标停住就能看到 `field: problem` 全文（不用点、不用切只读）。
                    .when(bad, |el| {
                        el.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(hint.clone())
                                .build(window, cx)
                        })
                    })
                    .child(if bad {
                        div()
                            .size(t().d(5.))
                            .rounded(t().r(3.))
                            .bg(rgb(t().p.danger))
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    })
                    .child(format!("{n}")),
            );
        }
        col.into_any_element()
    }

    fn trigger_back_to_detail(&mut self, cx: &mut Context<Self>) {
        self.triggers.layer = Layer::Detail;
        cx.notify();
    }

    /// 从流水宽层退回详情：层关掉、账留着（下次打开重拉一页就是最新的）。
    fn fires_back_to_detail(&mut self, cx: &mut Context<Self>) {
        self.triggers.layer = Layer::Detail;
        cx.notify();
    }

    // ── 清单校验（Desk#66）────────────────────────────────────

    /// 端点在这台引擎上到底有没有：没声明 = 老内核，整件事关掉。
    ///
    /// 只在打开代码层时问一次（`capabilities` 不会中途变）。不能拿「404 了再说」当
    /// 唯一入口 —— 没声明时我们连请求都不该发。
    fn validate_available(&self) -> bool {
        self.endpoint_disabled_reason("POST", "/v1/trigger-projects/validate")
            .is_none()
    }

    /// 一次编辑之后的防抖：500ms 内的连续输入只发最后一次。
    ///
    /// 每次编辑 `generation + 1`，Timer 醒来先问「这次停顿还是最新的吗」——
    /// 不是就什么都不做（不排队、不补发）。
    fn debounce_validate(&mut self, cx: &mut Context<Self>) {
        let path = self.triggers.code.path.clone();
        if !self.triggers.code.check.armed(path.as_deref(), self.triggers.code.editing) {
            return;
        }
        if !self.validate_available() {
            self.triggers.code.check.disable();
            return;
        }
        let generation = self.triggers.code.check.begin_edit();
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::trigger_validate::DEBOUNCE)
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.triggers.code.check.take(generation) {
                    this.run_validate(cx);
                }
            });
        })
        .detach();
    }

    /// 真发一次 `POST /v1/trigger-projects/validate`（草稿原文原样透传）。
    ///
    /// 行号是引擎算的 —— 我们把 `Textarea` 里的原文当字符串给它，自己**不解析**。
    fn run_validate(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(name), Some(path)) = (
            self.triggers.client.clone(),
            self.triggers.code.name.clone(),
            self.triggers.code.path.clone(),
        ) else {
            return;
        };
        if path != crate::trigger_validate::MANIFEST {
            return;
        }
        let draft = self.triggers.code.text.read(cx).value().to_string();
        self.triggers.code.check.start(&draft);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (n, d) = (name.clone(), draft.clone());
            let res = handle
                .spawn(async move {
                    let manifest = serde_json::Value::String(d);
                    client.validate(&n, &manifest).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Ok(got)) => {
                        let current = this.triggers.code.text.read(cx).value().to_string();
                        this.triggers
                            .code
                            .check
                            .loaded(&draft, &current, std::time::Instant::now(), got);
                        this.schedule_ok_expiry(cx);
                    }
                    // 老内核没这条端点（Nous#115 未部署 / 没声明）：**静默降级**。
                    // 不标红、不拦保存、chip 不挂 —— 校验是锦上添花。
                    Ok(Err(EngineError::Engine { status: 404, .. }))
                    | Ok(Err(EngineError::Engine { status: 405, .. })) => {
                        log::info!("触发器：这台引擎没有 validate（{path}），清单校验静默关掉");
                        this.triggers.code.check.degraded();
                    }
                    // 连不上 / 500 / 回包不像话：这次答案作废，下次编辑再试。
                    Ok(Err(e)) => {
                        log::warn!("清单校验没回话：{e}");
                        this.triggers.code.check.retry_later();
                    }
                    Err(e) => {
                        log::warn!("清单校验任务挂了：{e}");
                        this.triggers.code.check.retry_later();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 绿 chip 短显示后自己收掉（不刷屏，也不用再等一次编辑）。
    fn schedule_ok_expiry(&mut self, cx: &mut Context<Self>) {
        if self.triggers.code.check.phase() != crate::trigger_validate::Phase::Ok {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::trigger_validate::OK_LINGER)
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .triggers
                    .code
                    .check
                    .expire_ok(std::time::Instant::now())
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn trigger_diff(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::diff::{self as d, Kind, Row};
        let text = self.triggers.code.text.read(cx).value().to_string();
        let old = self.triggers.code.base.clone();
        let lines = d::diff(&old, &text);
        let st = d::stat(&lines);
        let rows = d::rows(&lines, 3, &self.triggers.code.diff_open);
        let folded = rows.iter().filter(|r| matches!(r, Row::Fold { .. })).count();

        // 头上那行：`+7 −3`；干净时说「和 HEAD 一样」。
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(t().d(8.))
            .px(t().d(10.))
            .h(t().d(26.))
            .flex_none()
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(if st.added > 0 { t().p.accent_fg } else { t().p.muted }))
                    .child(format!("+{}", st.added)),
            )
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(if st.removed > 0 { t().p.danger } else { t().p.muted }))
                    .child(format!("−{}", st.removed)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.muted))
                    .child(if st.added == 0 && st.removed == 0 {
                        "和 HEAD 里的这一版一模一样".to_string()
                    } else if folded > 0 {
                        format!("{folded} 处未变已折叠 · 点开看")
                    } else {
                        "相对 HEAD 的改动".to_string()
                    }),
            );

        let no_col = |n: Option<usize>| {
            div()
                .w(t().d(30.))
                .flex_none()
                .pr(t().d(7.))
                .text_right()
                .text_size(t().fs(9.))
                .text_color(rgb(t().p.muted))
                .child(n.map(|n| n.to_string()).unwrap_or_default())
        };

        let body: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| match row {
                Row::Fold { start, count } => div()
                    .id(ElementId::Name(format!("tdiff-fold-{start}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(t().d(20.))
                    .px(t().d(6.))
                    .rounded(t().r(4.))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.triggers.code.diff_open.insert(start);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.accent_fg))
                            .child(format!("⋯ {count} 行未变，点开")),
                    )
                    .into_any_element(),
                Row::Line(i) => {
                    let line = &lines[i];
                    let (tint, fg) = match line.kind {
                        Kind::Add => (Some(t().p.accent_soft), t().p.accent_fg),
                        Kind::Del => (None, t().p.danger),
                        Kind::Same => (None, t().p.text_2),
                    };
                    div()
                        .flex()
                        .flex_row()
                        .min_h(t().d(19.))
                        .when_some(tint, |el, c| el.bg(rgb(c)))
                        // 删的行在左边来一条红，不铺底色 —— 一屏里红块太多就没法读了
                        .when(line.kind == Kind::Del, |el| {
                            el.border_l(t().d(2.)).border_color(rgb(t().p.danger))
                        })
                        .when(line.kind == Kind::Add, |el| {
                            el.border_l(t().d(2.)).border_color(rgb(t().p.accent))
                        })
                        .child(no_col(line.old_no))
                        .child(no_col(line.new_no))
                        .child(
                            div()
                                .w(t().d(11.))
                                .flex_none()
                                .text_size(t().fs(9.5))
                                .text_color(rgb(fg))
                                .child(match line.kind {
                                    Kind::Add => "+",
                                    Kind::Del => "−",
                                    Kind::Same => "",
                                }),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(fg))
                                .child(if line.text.is_empty() {
                                    " ".to_string()
                                } else {
                                    line.text.to_string()
                                }),
                        )
                        .into_any_element()
                }
            })
            .collect();

        div()
            .id("trigger-diff-scroll")
            .flex_1()
            .min_h(t().d(0.))
            .flex()
            .flex_col()
            .bg(rgb(t().p.code_bg))
            .child(head)
            .child(
                div()
                    .id("trigger-diff-body")
                    .flex_1()
                    .min_h(t().d(0.))
                    .overflow_scroll()
                    .p(t().d(6.))
                    .child(div().flex().flex_col().children(body)),
            )
            .into_any_element()
    }

    /// 「发布」按下去之前那一屏：这次会提交什么、仓库什么状态、大概要等多久。
    fn trigger_preflight_block(&self, _cx: &mut Context<Self>) -> AnyElement {
        let code = &self.triggers.code;
        let item = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.triggers.iter().find(|t| Some(&t.name) == code.name.as_ref()))
            .cloned();
        let repo = self.triggers.data.as_ref().and_then(|d| d.repo.clone());
        let name = code.name.clone().unwrap_or_default();
        let running = code.busy;
        let elapsed = code
            .publish_started
            .map(|s| s.elapsed().as_secs())
            .or(code.publish_elapsed);

        let human = |n: u64| -> String {
            if n >= 1024 * 1024 {
                format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
            } else if n >= 1024 {
                format!("{:.1} KB", n as f64 / 1024.0)
            } else {
                format!("{n} B")
            }
        };

        let file_rows: Vec<AnyElement> = code
            .files
            .iter()
            .map(|f| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .py(t().d(2.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.text_2))
                            .child(f.path.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(t().d(6.))
                            .when(f.changed, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(t().d(4.))
                                        .when(f.added > 0, |el| {
                                            el.child(
                                                div()
                                                    .text_size(t().fs(9.5))
                                                    .text_color(rgb(t().p.accent_fg))
                                                    .child(format!("+{}", f.added)),
                                            )
                                        })
                                        .when(f.removed > 0, |el| {
                                            el.child(
                                                div()
                                                    .text_size(t().fs(9.5))
                                                    .text_color(rgb(t().p.danger))
                                                    .child(format!("−{}", f.removed)),
                                            )
                                        }),
                                )
                            })
                            .child(
                                div()
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(human(f.size)),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let file_count = code.files.len();

        // 「谁受影响」（Nous#117）：回执优先（那一趟已经算过），没有就看发布前那次问话
        // （点「发布…」时就问了）。三态各画各的，**不拿空白 / 0 冒充一种**。
        let impact_section = publish_impact_section(crate::trigger_refs::publish_judgement(
            code.publish.as_ref(),
            &code.probe,
        ));

        let repo_line = match &repo {
            Some(r) => {
                let mut bits = vec![r.branch.clone().unwrap_or_else(|| "—".into())];
                if r.ahead > 0 {
                    bits.push(format!("领先 {} 个提交", r.ahead));
                }
                if r.behind > 0 {
                    bits.push(format!("落后 {} 个提交", r.behind));
                }
                bits.push(if r.dirty {
                    format!("仓库有 {} 个未提交改动", r.dirty_count)
                } else {
                    "工作区干净".to_string()
                });
                bits.join(" · ")
            }
            None => "拿不到仓库状态".to_string(),
        };

        div()
            .p(t().d(14.))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .flex()
            .flex_col()
            .gap(t().d(9.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child("将要提交"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child(format!("{file_count} 个文件 + index.json")),
                    ),
            )
            .child(div().flex().flex_col().children(file_rows))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .py(t().d(2.5))
                    .child(
                        div()
                            .flex_1()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.accent_fg))
                            .child("index.json"),
                    )
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child(if item.as_ref().map(|i| i.tracked).unwrap_or(false) {
                                format!("改写 {name} 这一条")
                            } else {
                                format!("新增 {name} 这一条")
                            }),
                    ),
            )
            .child(
                div()
                    .pt(t().d(7.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .text_size(t().fs(9.5))
                    .line_height(t().d(14.))
                    .text_color(rgb(t().p.muted))
                    .child(repo_line),
            )
            .child(
                div()
                    .text_size(t().fs(9.5))
                    .line_height(t().d(14.))
                    .text_color(rgb(t().p.muted))
                    .child(
                        "整条一般 1–3 分钟。任何一步炸了就停在那一步：check / build 失败等于什么都没提交，\
                         推送失败则本地提交留着，不会丢。",
                    ),
            )
            .children(impact_section)
            .when(running || elapsed.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(t().d(6.))
                        .child(
                            div()
                                .text_size(t().fs(10.))
                                .text_color(rgb(if running { t().p.warn } else { t().p.accent_fg }))
                                .child(if running {
                                    format!("发布中 · 已用 {}s", elapsed.unwrap_or(0))
                                } else {
                                    format!("上次用时 {}s", elapsed.unwrap_or(0))
                                }),
                        )
                        .child(
                            div()
                                .text_size(t().fs(9.5))
                                .text_color(rgb(t().p.muted))
                                .child(if running {
                                    "引擎一次跑完才回话，这里只能给计时"
                                } else {
                                    ""
                                }),
                        ),
                )
            })
            .into_any_element()
    }

    fn trigger_publish_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let item = self
            .triggers
            .data
            .as_ref()
            .and_then(|d| d.triggers.iter().find(|t| Some(&t.name) == self.triggers.code.name.as_ref()))
            .cloned();
        let busy = self.triggers.code.busy;
        let publish = self.triggers.code.publish.clone();
        let err = self.triggers.code.publish_error.clone();
        let steps = ["cargo check", "cargo build", "node index.mjs", "commit", "push"];
        let step_rows: Vec<AnyElement> = steps
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let done = publish.is_some() || (busy && i == 0);
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(t().d(8.))
                    .py(t().d(4.5))
                    .child(
                        div()
                            .w(t().d(16.))
                            .flex_none()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(if done { t().p.accent_fg } else { t().p.muted }))
                            .child(format!("{:02}", i + 1)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.text_2))
                                    .child(*label),
                            )
                            .child(
                                div()
                                    .mt(t().d(2.))
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(match *label {
                                        "cargo check" => "编不过就不提交 · 一般 20–90s",
                                        "cargo build" => "产物落 target/debug · 30–120s",
                                        "node index.mjs" => "重扫索引 · 秒级",
                                        "commit" => "只 add 这个触发器 + index.json",
                                        _ => "推到 origin/main",
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(if done { t().p.accent_fg } else { t().p.muted }))
                            .child(if busy { "跑…".to_string() } else if done { "通过".to_string() } else { "待".to_string() }),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .w(t().d(372.))
            .flex_none()
            .h_full()
            .bg(rgb(t().p.panel_alt))
            .border_l(t().d(1.))
            .border_color(rgb(t().p.line))
            .child(
                div()
                    .p(t().d(16.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(
                        div()
                            .text_size(t().fs(12.))
                            .text_color(rgb(t().p.text))
                            .child(format!(
                                "发布 {}",
                                self.triggers.code.name.clone().unwrap_or_default()
                            )),
                    )
                    .child(
                        div()
                            .mt(t().d(3.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .child("五步跑完才推；失败就停在出错那一步。"),
                    ),
            )
            .child(
                div()
                    .id("trigger-publish-scroll")
                    .flex_1()
                    .min_h(t().d(0.))
                    .overflow_y_scroll()
                    .child(self.trigger_preflight_block(cx))
                    .child(
                        div()
                            .p(t().d(14.))
                            .border_b(t().d(1.))
                            .border_color(rgb(t().p.line_soft))
                            .child(
                                div()
                                    .mb(t().d(8.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(t().fs(9.5))
                                            .text_color(rgb(t().p.muted))
                                            .child("流水线"),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .text_size(t().fs(9.5))
                                            .text_color(rgb(t().p.muted))
                                            .child(if busy {
                                                "发布中…".to_string()
                                            } else if let Some(p) = &publish {
                                                format!(
                                                    "{}{}",
                                                    if p.pushed { "已推送" } else { "未推送" },
                                                    p.head.clone().map(|h| format!(" · {h}")).unwrap_or_default()
                                                )
                                            } else {
                                                "待发布".to_string()
                                            }),
                                    ),
                            )
                            .child(div().flex().flex_col().children(step_rows)),
                    )
                    .child(
                        div()
                            .p(t().d(14.))
                            .border_b(t().d(1.))
                            .border_color(rgb(t().p.line_soft))
                            .child(
                                div()
                                    .mb(t().d(8.))
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child("参数声明"),
                            )
                            .children(item.as_ref().map(|it| {
                                let cards: Vec<AnyElement> = it.params.iter().map(|p| self.param_card(p)).collect();
                                div().flex().flex_col().gap(t().d(6.)).children(cards).into_any_element()
                            }))
                            .children(item.is_none().then(|| {
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.muted))
                                    .child("没有参数")
                            })),
                    )
                    .child(
                        div()
                            .p(t().d(14.))
                            .child(
                                div()
                                    .mb(t().d(6.))
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.muted))
                                    .child("结果"),
                            )
                            .children(err.as_ref().map(|e| {
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.danger))
                                    .child(e.clone())
                            }))
                            .children(publish.as_ref().map(|p| {
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(if p.pushed { t().p.accent_fg } else { t().p.warn }))
                                    .child(format!(
                                        "committed={} pushed={} ahead={} {}",
                                        p.committed,
                                        p.pushed,
                                        p.ahead,
                                        p.push_error
                                    ))
                            }))
                            .children((err.is_none() && publish.is_none()).then(|| {
                                div()
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.muted))
                                    .child(if self.triggers.code.publish_busy {
                                        "引擎那一趟还在跑。跑完点下面那颗按钮看结果。"
                                    } else {
                                        "点下面的「发布」开始。"
                                    })
                            })),
                    ),
            )
            .child(
                div()
                    .p(t().d(14.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .when(self.triggers.code.preflight && !busy, |el| {
                        el.flex()
                            .flex_row()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("trigger-preflight-cancel")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_1()
                                    .h(t().d(32.))
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.triggers.code.preflight = false;
                                        cx.notify();
                                    }))
                                    .child("再看一眼"),
                            )
                            .child(
                                div()
                                    .id("trigger-preflight-go")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(t().d(6.))
                                    .flex_1()
                                    .h(t().d(32.))
                                    .rounded(t().r(6.))
                                    .bg(rgb(t().p.accent))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.publish_trigger(window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Upload)
                                            .size(t().d(14.))
                                            .text_color(rgb(t().p.on_accent)),
                                    )
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.on_accent))
                                            .child("开始发布"),
                                    ),
                            )
                    })
                    .when(!self.triggers.code.preflight || busy, |el| {
                        el.child(
                            div()
                                .id("trigger-publish-btn")
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(t().d(6.))
                                .h(t().d(32.))
                                .rounded(t().r(6.))
                                .bg(rgb(if busy { t().p.disabled } else { t().p.accent }))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    if this.triggers.code.busy {
                                        return;
                                    }
                                    // 上一趟碰了 409：引擎那边还在跑，别又打一次 —— 直接刷新看结果。
                                    if this.triggers.code.publish_busy {
                                        this.triggers.code.publish_busy = false;
                                        this.triggers.code.notice = None;
                                        this.load_trigger_list(true, cx);
                                        cx.notify();
                                        return;
                                    }
                                    // 先出检查单，别让人对着一个五步流水线干等。
                                    this.triggers.code.preflight = true;
                                    // 同时先问一句「这次会弄坏谁」（失败就跳过那一节，不阻塞发布）。
                                    this.ask_preflight(cx);
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(IconName::Upload)
                                        .size(t().d(14.))
                                        .text_color(rgb(t().p.on_accent)),
                                )
                                .child(
                                    div()
                                        .text_size(t().fs(11.))
                                        .text_color(rgb(t().p.on_accent))
                                        .child(if busy {
                                            "发布中…"
                                        } else if self.triggers.code.publish_busy {
                                            "看上一趟的结果"
                                        } else {
                                            "发布…"
                                        }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Desktop {
    fn trigger_wizard(&self, cx: &mut Context<Self>) -> AnyElement {
        let step = self.triggers.wizard.step;
        let busy = self.triggers.wizard.busy;
        let err = self.triggers.wizard.err.clone();
        let steps = ["身份", "参数声明", "骨架预览", "建"];
        let step_bar: Vec<AnyElement> = steps
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let n = (i + 1) as u8;
                let on = n == step;
                let done = n < step;
                div()
                    .flex()
                    .items_center()
                    .gap(t().d(8.))
                    .child(
                        div()
                            .size(t().d(20.))
                            .rounded(t().r(10.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(if on {
                                t().p.accent
                            } else if done {
                                t().p.accent_soft
                            } else {
                                t().p.panel
                            }))
                            .border(t().d(1.))
                            .border_color(rgb(if on {
                                t().p.accent
                            } else if done {
                                t().p.accent_soft
                            } else {
                                t().p.line
                            }))
                            .text_size(t().fs(9.5))
                            .text_color(rgb(if on {
                                t().p.on_accent
                            } else if done {
                                t().p.accent_fg
                            } else {
                                t().p.muted
                            }))
                            .child(if done { "✓".to_string() } else { format!("{n:02}") }),
                    )
                    .child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(if on { t().p.text } else { t().p.muted }))
                            .child(*label),
                    )
                    .children((i + 1 < steps.len()).then(|| {
                        div()
                            .w(t().d(44.))
                            .h(t().d(1.))
                            .mx(t().d(10.))
                            .bg(rgb(t().p.line))
                    }))
                    .into_any_element()
            })
            .collect();

        let form: AnyElement = match step {
            1 => div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(t().fs(16.))
                        .text_color(rgb(t().p.text))
                        .child("先给它一个身份"),
                )
                .child(
                    div()
                        .mt(t().d(5.))
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.muted))
                        .child("目录名 = name = 产物名，三合一，建完改不了。"),
                )
                .child(wizard_field("名字", "建完改不了", div().h(t().d(31.)).child(Input::new(&self.triggers.wizard.name)).into_any_element()))
                .child(wizard_field("一句话说明", "卡片上就靠它认人", div().h(t().d(31.)).child(Input::new(&self.triggers.wizard.summary)).into_any_element()))
                .child(wizard_field("类别", "可空 = 未分类；写个不存在的名字就顺手建了", div().h(t().d(31.)).child(Input::new(&self.triggers.wizard.category)).into_any_element()))
                .into_any_element(),
            2 => self.wizard_params_step(cx),
            _ => div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(t().fs(16.))
                        .text_color(rgb(t().p.text))
                        .child("建之前最后看一眼"),
                )
                .child(
                    div()
                        .mt(t().d(5.))
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.muted))
                        .child("三份文件已经生成，形状校验通过。建完只在工作区，不 commit、不 push。"),
                )
                .child(
                    div()
                        .mt(t().d(16.))
                        .flex()
                        .flex_col()
                        .gap(t().d(6.))
                        .child(check_line("名字合格，目录不存在"))
                        .child(check_line("必填四项齐全（name / version / summary / category）"))
                        .child(check_line("参数声明合法（epoch / select + options）"))
                        .child(check_line("骨架能编过（println 一行 JSON）")),
                )
                .child(
                    div()
                        .mt(t().d(16.))
                        .p(t().d(10.))
                        .rounded(t().r(7.))
                        .bg(rgb(t().p.warn_soft))
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.warn))
                        .child("建完是「未发布」：没有产物、不在 HEAD，调度器看不到它。发布才会 check + build + index + commit + push。"),
                )
                .into_any_element(),
        };

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            // 浮层要挡住下层：面板里的空白没 hitbox，否则点击会穿到卡片（坑.md 59）。
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(10.))
                    .h(t().d(52.))
                    .px(t().d(20.))
                    .border_b(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .child(
                        div()
                            .id("trigger-wizard-cancel")
                            .flex()
                            .items_center()
                            .gap(t().d(5.))
                            .h(t().d(24.))
                            .px(t().d(8.))
                            .rounded(t().r(5.))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.trigger_layer(Layer::Main, cx);
                            }))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(t().d(13.))
                                    .text_color(rgb(t().p.muted)),
                            )
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.muted))
                                    .child("取消"),
                            ),
                    )
                    .child(div().flex().flex_row().items_center().gap(t().d(0.)).children(step_bar))
                    .child(div().flex_1())
                    .child(
                        div()
                            .h(t().d(19.))
                            .px(t().d(6.))
                            .flex()
                            .items_center()
                            .rounded(t().r(4.))
                            .bg(rgb(t().p.surface))
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.muted))
                            .child("建完是未发布"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(t().d(0.))
                    .child(
                        div()
                            .id("trigger-wizard-form")
                            .flex()
                            .flex_col()
                            .w(t().d(470.))
                            .flex_none()
                            .h_full()
                            .overflow_y_scroll()
                            .p(t().d(22.))
                            .border_r(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .child(form)
                            .children(err.as_ref().map(|e| {
                                div()
                                    .mt(t().d(12.))
                                    .text_size(t().fs(10.5))
                                    .text_color(rgb(t().p.danger))
                                    .child(e.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(t().d(0.))
                            .bg(rgb(t().p.panel_alt))
                            .child(
                                div()
                                    .p(t().d(16.))
                                    .border_b(t().d(1.))
                                    .border_color(rgb(t().p.line_soft))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(t().d(8.))
                                            .child(
                                                div()
                                                    .text_size(t().fs(11.))
                                                    .text_color(rgb(t().p.text))
                                                    .child("预览"),
                                            )
                                            .child(
                                                div()
                                                    .h(t().d(16.))
                                                    .px(t().d(5.))
                                                    .flex()
                                                    .items_center()
                                                    .rounded(t().r(3.))
                                                    .bg(rgb(t().p.surface))
                                                    .text_size(t().fs(9.))
                                                    .text_color(rgb(t().p.muted))
                                                    .child(crate::text_clip::clip(self.triggers.wizard.name.read(cx).value().as_ref(), 40)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .mt(t().d(3.))
                                            .text_size(t().fs(10.))
                                            .text_color(rgb(t().p.muted))
                                            .child("参数一改，这里跟着变。"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("trigger-wizard-preview")
                                    .flex_1()
                                    .min_h(t().d(0.))
                                    .overflow_y_scroll()
                                    .p(t().d(20.))
                                    .child(code_block(&self.wizard_preview(cx))),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(8.))
                    .h(t().d(56.))
                    .px(t().d(20.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child(match step {
                                1 => "身份 · 下一步填参数".to_string(),
                                2 => "参数声明 · 下一步看骨架".to_string(),
                                _ => "4 项校验通过 · 建完是未发布".to_string(),
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("trigger-wizard-prev")
                            .h(t().d(28.))
                            .px(t().d(11.))
                            .flex()
                            .items_center()
                            .rounded(t().r(6.))
                            .border(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .cursor_pointer()
                            .hover(|h| h.bg(rgb(t().p.hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                let step = this.triggers.wizard.step;
                                if step <= 1 {
                                    this.trigger_layer(Layer::Main, cx);
                                } else {
                                    this.wizard_step(step - 1, cx);
                                }
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.text_2))
                                    .child(if step <= 1 { "取消" } else { "上一步" }),
                            ),
                    )
                    .child(
                        div()
                            .id("trigger-wizard-next")
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(t().d(28.))
                            .px(t().d(12.))
                            .rounded(t().r(6.))
                            .bg(rgb(if busy { t().p.disabled } else { t().p.accent }))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.triggers.wizard.busy {
                                    return;
                                }
                                let step = this.triggers.wizard.step;
                                if step < 3 {
                                    this.wizard_step(step + 1, cx);
                                } else {
                                    this.create_trigger(window, cx);
                                }
                            }))
                            .child(
                                div()
                                    .text_size(t().fs(11.))
                                    .text_color(rgb(t().p.on_accent))
                                    .child(match step {
                                        1 => "下一步：参数",
                                        2 => "下一步：看骨架",
                                        _ if busy => "建…",
                                        _ => "建 morning-review",
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 向导里那两行参数（演示版固定）。建的时候原样写进 nous.json。
    /// 第 2 步：左边参数清单，右边是选中那条的全部字段（demo 方案 C）。
    fn wizard_params_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let drafts = &self.triggers.wizard.params;
        let sel = self.triggers.wizard.param_sel.min(drafts.len().saturating_sub(1));

        // 左列：一个一行，必填给个红点，类型用徽章色区分。
        let mut rows: Vec<AnyElement> = vec![];
        for (i, d) in drafts.iter().enumerate() {
            let name = d.name.read(cx).value().trim().to_string();
            let on = i == sel;
            let ep = d.kind == "epoch";
            let sel_kind = d.kind == "select";
            rows.push(
                div()
                    .id(ElementId::Name(format!("wp-row-{i}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(t().d(6.))
                    .h(t().d(27.))
                    .px(t().d(9.))
                    .cursor_pointer()
                    .when(on, |el| el.bg(rgb(t().p.surface)).border_l(t().d(2.)).border_color(rgb(t().p.accent)))
                    .hover(|h| h.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.wizard_param_select(i, cx);
                    }))
                    .child(
                        div()
                            .size(t().d(5.))
                            .rounded(t().r(3.))
                            .flex_none()
                            .bg(rgb(if d.required { t().p.danger } else { t().p.line })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(t().d(0.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(if name.is_empty() { t().p.muted } else { t().p.text_2 }))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(if name.is_empty() { "未命名".to_string() } else { name }),
                    )
                    .child(
                        div()
                            .px(t().d(4.))
                            .h(t().d(15.))
                            .flex()
                            .items_center()
                            .rounded(t().r(3.))
                            .bg(rgb(if ep {
                                t().p.accent_soft
                            } else if sel_kind {
                                t().p.warn_soft
                            } else {
                                t().p.surface
                            }))
                            .text_size(t().fs(8.5))
                            .text_color(rgb(if ep {
                                t().p.accent_fg
                            } else if sel_kind {
                                t().p.warn
                            } else {
                                t().p.muted
                            }))
                            .child(d.kind.clone()),
                    )
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .id("wp-add")
                .flex()
                .items_center()
                .h(t().d(28.))
                .px(t().d(9.))
                .mt(t().d(2.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line_soft))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.muted))
                .cursor_pointer()
                .hover(|h| h.bg(rgb(t().p.hover)).text_color(rgb(t().p.accent_fg)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.wizard_param_add(window, cx);
                }))
                .child("＋ 加一个参数")
                .into_any_element(),
        );

        // 右列：选中参数的全字段。
        let detail: AnyElement = if let Some(d) = drafts.get(sel) {
            let kind_tabs: Vec<AnyElement> = PARAM_KINDS
                .iter()
                .map(|k| {
                    let kstatic: &'static str = k;
                    let on = d.kind == *k;
                    div()
                        .id(ElementId::Name(format!("wp-kind-{k}").into()))
                        .px(t().d(7.))
                        .h(t().d(22.))
                        .flex()
                        .items_center()
                        .rounded(t().r(4.))
                        .bg(rgb(if on { t().p.accent } else { t().p.surface }))
                        .text_size(t().fs(9.5))
                        .text_color(rgb(if on { t().p.on_accent } else { t().p.text_2 }))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(if on { t().p.accent } else { t().p.hover })))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.wizard_param_set_kind(sel, kstatic, cx);
                        }))
                        .child(*k)
                        .into_any_element()
                })
                .collect();
            let kind_hint = match d.kind.as_str() {
                "epoch" => "UTC 秒；页面上按本地时间挑",
                "number" => "整数或小数",
                "string" => "单行文本",
                "text" => "多行文本",
                "boolean" => "是 / 否",
                "select" => "从固定几项里选，下面填选项",
                _ => "",
            };
            div()
                .flex()
                .flex_col()
                .gap(t().d(9.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(t().d(7.))
                        .child(
                            div()
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.text))
                                .child("参数字段"),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("wp-del")
                                .size(t().d(21.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(t().r(4.))
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.muted))
                                .cursor_pointer()
                                .hover(|h| h.bg(rgb(t().p.danger_soft)).text_color(rgb(t().p.danger)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.wizard_param_del(sel, cx);
                                }))
                                .child("✕"),
                        ),
                )
                .child(wizard_field("参数名", "写进 nous.json 的 name", div().h(t().d(28.)).child(Input::new(&d.name)).into_any_element()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(t().d(5.))
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(t().p.text_2))
                                .child("类型"),
                        )
                        .child(div().flex().flex_row().flex_wrap().gap(t().d(5.)).children(kind_tabs))
                        .child(
                            div()
                                .text_size(t().fs(9.5))
                                .text_color(rgb(t().p.muted))
                                .child(kind_hint.to_string()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(t().d(7.))
                        .h(t().d(24.))
                        .child(
                            div()
                                .id("wp-required")
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(t().d(15.))
                                .rounded(t().r(3.))
                                .border(t().d(1.))
                                .border_color(rgb(if d.required { t().p.accent } else { t().p.line }))
                                .bg(rgb(if d.required { t().p.accent } else { t().p.surface }))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.wizard_param_toggle_required(sel, cx);
                                }))
                                .when(d.required, |el| {
                                    el.child(Icon::new(IconName::Check).size(t().d(10.)).text_color(rgb(t().p.on_accent)))
                                }),
                        )
                        .child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(t().p.text_2))
                                .child("必填 · 不给就报错"),
                        ),
                )
                .child(wizard_field("标签", "卡片上给人看的名字", div().h(t().d(28.)).child(Input::new(&d.label)).into_any_element()))
                .when(d.kind == "select", |el| {
                    el.child(wizard_field("选项", "逗号分隔；只有 select 用得上", div().h(t().d(28.)).child(Input::new(&d.options)).into_any_element()))
                })
                .child(wizard_field("说明", "会显示在参数卡上", div().h(t().d(28.)).child(Input::new(&d.help)).into_any_element()))
                .child(wizard_field("默认值", "可空；number 填数字，boolean 填 true / false", div().h(t().d(28.)).child(Input::new(&d.default)).into_any_element()))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.muted))
                .child("左边还没有参数 —— 空着也能建，收不到参数就是了。")
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(t().d(8.))
                    .child(
                        div()
                            .text_size(t().fs(16.))
                            .text_color(rgb(t().p.text))
                            .child("这个触发器要人填什么"),
                    )
                    .child(
                        div()
                            .text_size(t().fs(10.))
                            .text_color(rgb(t().p.muted))
                            .child("左边选一个，右边改它的字段"),
                    ),
            )
            .child(
                div()
                    .mt(t().d(12.))
                    .flex()
                    .flex_row()
                    .h(t().d(310.))
                    .min_h(t().d(310.))
                    .rounded(t().r(7.))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.line))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("wp-list-scroll")
                            .w(t().d(196.))
                            .flex_none()
                            .flex_1()
                            .min_h(t().d(0.))
                            .overflow_y_scroll()
                            .bg(rgb(t().p.panel_alt))
                            .border_r(t().d(1.))
                            .border_color(rgb(t().p.line))
                            .children(rows),
                    )
                    .child(
                        div()
                            .id("wp-detail-scroll")
                            .flex_1()
                            .min_w(t().d(0.))
                            .min_h(t().d(0.))
                            .overflow_y_scroll()
                            .p(t().d(14.))
                            .child(detail),
                    ),
            )
            .into_any_element()
    }

    fn wizard_preview(&self, cx: &mut Context<Self>) -> String {
        let name = {
            let v = self.triggers.wizard.name.read(cx).value().trim().to_string();
            if v.is_empty() { "morning-review".to_string() } else { v }
        };
        let summary = {
            let v = self.triggers.wizard.summary.read(cx).value().trim().to_string();
            if v.is_empty() { "每天第一条会话时，按昨天的日志起一条复盘".to_string() } else { v }
        };
        let category = self.triggers.wizard.category.read(cx).value().trim().to_string();
        let mut lines = vec![
            "{".to_string(),
            format!("  \"name\": \"{name}\","),
            "  \"version\": \"0.1.0\",".to_string(),
            format!("  \"summary\": \"{summary}\","),
            format!("  \"category\": [\"{category}\"],"),
            format!("  \"binary\": \"{name}\","),
            "  \"params\": [".to_string(),
        ];
        let parsed = params_json(&self.triggers.wizard.params, cx);
        for (i, p) in parsed.iter().enumerate() {
            let comma = if i + 1 == parsed.len() { "" } else { "," };
            lines.push(format!("    {}{comma}", p));
        }
        lines.push("  ]".to_string());
        lines.push("}".to_string());
        lines.join("\n")
    }

    fn trigger_confirm_scrim(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("trigger-confirm-scrim")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .bg(rgba(t().p.scrim))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.triggers.confirm.open = false;
                cx.notify();
            }))
            .into_any_element()
    }

    fn trigger_confirm(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.triggers.confirm.name.clone();
        let purge = self.triggers.confirm.purge;
        let matches = self.triggers.confirm.input.read(cx).value().trim() == name;
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            // 浮层要挡住下层：面板里的空白没 hitbox，否则点击会穿到卡片（坑.md 59）。
            .block_mouse_except_scroll()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(t().d(420.))
                    .flex()
                    .flex_col()
                    .p(t().d(20.))
                    .rounded(t().r(10.))
                    .bg(rgb(t().p.panel))
                    .border(t().d(1.))
                    .border_color(rgb(t().p.danger_soft))
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(t().fs(14.))
                            .text_color(rgb(t().p.text))
                            .child(if purge {
                                format!("彻底删除 {name}？")
                            } else {
                                format!("归档 {name}？")
                            }),
                    )
                    .child(
                        div()
                            .mt(t().d(7.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.muted))
                            .child(if purge {
                                format!(
                                    "它会从 .archive/{name}/ 里删掉并提交 + 推送 —— 这是唯一一种连备份都不留的操作，删了就找不回来了。只是不想看见它的话，用「归档」就够。"
                                )
                            } else {
                                format!(
                                    "整个项目目录会移到 .archive/{name}/ 并提交 + 推送。GitHub 上不再有它，但备份还在仓库里，随时能恢复。"
                                )
                            }),
                    )
                    .child(
                        div()
                            .mt(t().d(13.))
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(format!("手输名字 {name} 确认")),
                    )
                    .child(
                        div()
                            .mt(t().d(6.))
                            .h(t().d(30.))
                            .child(Input::new(&self.triggers.confirm.input)),
                    )
                    .child(
                        div()
                            .mt(t().d(14.))
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(t().d(8.))
                            .child(
                                div()
                                    .id("trigger-confirm-cancel")
                                    .h(t().d(28.))
                                    .px(t().d(11.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .border(t().d(1.))
                                    .border_color(rgb(t().p.line))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(t().p.hover)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.triggers.confirm.open = false;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.text_2))
                                            .child("取消"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("trigger-confirm-ok")
                                    .h(t().d(28.))
                                    .px(t().d(11.))
                                    .flex()
                                    .items_center()
                                    .rounded(t().r(6.))
                                    .bg(rgb(if matches { t().p.danger } else { t().p.disabled }))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if this.triggers.confirm.input.read(cx).value().trim()
                                            == this.triggers.confirm.name
                                        {
                                            if this.triggers.confirm.purge {
                                                let n = this.triggers.confirm.name.clone();
                                                this.triggers.confirm.open = false;
                                                this.triggers.archived_detail = None;
                                                this.purge_trigger(&n, cx);
                                            } else {
                                                this.confirm_archive(cx);
                                            }
                                        }
                                    }))
                                    .child(
                                        div()
                                            .text_size(t().fs(11.))
                                            .text_color(rgb(t().p.on_accent))
                                            .child(if purge { "确认删除" } else { "归档并推送" }),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn check_line(text: &str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t().d(6.))
        .child(
            Icon::new(IconName::Check)
                .size(t().d(12.))
                .text_color(rgb(t().p.accent)),
        )
        .child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.text_2))
                .child(text.to_string()),
        )
        .into_any_element()
}

fn wizard_field(label: &str, hint: &str, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .mt(t().d(16.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(t().d(7.))
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.text_2))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.muted))
                        .child(hint.to_string()),
                ),
        )
        .child(div().mt(t().d(6.)).child(body))
        .into_any_element()
}

fn code_block(text: &str) -> AnyElement {
    let lines: Vec<AnyElement> = text
        .lines()
        .enumerate()
        .map(|(i, line)| {
            div()
                .flex()
                .flex_row()
                .min_h(t().d(19.))
                .child(
                    div()
                        .w(t().d(38.))
                        .flex_none()
                        .pr(t().d(9.))
                        .text_right()
                        .text_size(t().fs(9.5))
                        .text_color(rgb(t().p.muted))
                        .child(format!("{}", i + 1)),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(t().p.text_2))
                        .child(if line.is_empty() { " ".to_string() } else { line.to_string() }),
                )
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .p(t().d(8.))
        .rounded(t().r(8.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.code_bg))
        .children(lines)
        .into_any_element()
}


impl Desktop {
    /// 只读回看的代码块：坏行淡红底 + 行号红 + 行尾红气泡（Desk#66 · demo C）。
    ///
    /// 编辑态不画这些（`Textarea` 不支持行内着色），只有回到只读时才看得见。
    fn code_marked(&self, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let marks = self.triggers.code.check.marks();
        if marks.is_empty() {
            return code_block(text);
        }
        let lines: Vec<AnyElement> = text
            .lines()
            .enumerate()
            .map(|(i, line)| {
                let n = i + 1;
                let issue = marks.iter().find(|m| m.line == n).cloned();
                let bad = issue.is_some();
                let row = div()
                    .id(ElementId::Name(format!("trigger-code-line-{n}").into()))
                    .relative()
                    .flex()
                    .flex_row()
                    .min_h(t().d(19.))
                    .when(bad, |el| el.bg(rgba(t().p.danger_soft)))
                    .child(
                        div()
                            .w(t().d(38.))
                            .flex_none()
                            .pr(t().d(9.))
                            .text_right()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(if bad { t().p.danger } else { t().p.muted }))
                            .child(format!("{n}")),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(if line.is_empty() { " ".to_string() } else { line.to_string() }),
                    );
                match issue {
                    None => row.into_any_element(),
                    Some(issue) => {
                        // 行尾红气泡：写 `field: problem`，写不下就截；点气泡看全文。
                        let full = self.triggers.code.check.shows_full(n);
                        let label = crate::trigger_validate::bubble_text(&issue, full);
                        row.child(div().flex_1())
                            .child(
                                div()
                                    .id(ElementId::Name(format!("trigger-code-bubble-{n}").into()))
                                    .flex()
                                    .items_center()
                                    .h(t().d(16.))
                                    .mr(t().d(6.))
                                    .px(t().d(6.))
                                    .rounded(t().r(4.))
                                    .bg(rgb(t().p.danger))
                                    .cursor_pointer()
                                    .hover(|h| h.opacity(0.9))
                                    .text_size(t().fs(9.5))
                                    .text_color(rgb(t().p.on_accent))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.triggers.code.check.toggle_expanded(n);
                                        cx.notify();
                                    }))
                                    .child(label),
                            )
                            .into_any_element()
                    }
                }
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .p(t().d(8.))
            .rounded(t().r(8.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .bg(rgb(t().p.code_bg))
            .children(lines)
            .into_any_element()
    }
}

/// 拖起来的那个东西：只是「一个名字」，落点决定它插到哪。
pub(crate) struct DragTrigger {
    pub name: String,
}

/// 拖影：一条跟着鼠标的「正在搬这一行」。**不是那行本身** —— 原来那行留在原地，
/// 人一眼能看出「从哪儿搬」。
pub(crate) struct TriggerGhost {
    name: String,
}

impl Render for TriggerGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = t();
        div()
            .px(t.d(10.))
            .py(t.d(5.))
            .rounded(t.r(6.))
            .bg(rgb(t.p.panel))
            .border(t.d(1.))
            .border_color(rgb(t.p.accent))
            .shadow_lg()
            .text_size(t.fs(12.))
            .text_color(rgb(t.p.text))
            .child(self.name.clone())
    }
}
