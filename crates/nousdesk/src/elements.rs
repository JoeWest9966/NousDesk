//! 「元素库」页：方案 01 —— 资料库（两段清单 + 右栏详情，表单 / JSON 双视图）。
//!
//! 外观稿：`demo/elements/preview.html` 的 `#01`（用户从中挑的这一套）。
//! 骨架照旧面板 `k3skws` 块：**左清单（组在上、包在下）+ 右详情**，没有第三栏。
//!
//! ## 唯一真相是那份 JSON
//!
//! 选中一条 → 引擎给的 `fields` 就是 `draft`（`serde_json::Value`）。表单输入框、
//! JSON 编辑框都只是它的**两个视图**：
//!
//! - 表单改一个字段 → 写进 `draft`（只覆盖那个键，未知键一个不动）
//! - 切到 JSON → 从 `draft` 重新序列化（不是从输入框回读）
//! - JSON 里改了 → 保存时 `parse` 回 `draft`，解析失败就在本地标红、不发请求
//!
//! 这条是 `editor.rs`（模板编辑器）同一条准则。两份状态一定会在某次切换后分叉，
//! 而分叉的症状是「明明改了却没保存」—— 最难查的那种。
//!
//! ## 不做的事
//!
//! - **不校验业务**：`id` / `name` 必填、`id` 与文件名一致这些判定在引擎
//!   （`crates/nous/elements`），客户端只把 400 的 `{field, problem}` 原样显示。
//! - **不自己算断链**：`resolved.missing` 是引擎给的；这里只负责把它涂红。
//! - **不猜能力**：`Feature::Elements` 走 `capability.rs` 那一处；模块不在清单里
//!   就是灰入口，不做「先发了看 404」。
//! - 没有 rename：`id` 就是文件名，改名 = 新建 + 删旧的（引擎语义）。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::{Element, ElementKind, ElementReceipt, Elements, EngineError};

use crate::app::Desktop;

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

fn text_color() -> u32 {
    t().p.text
}
fn muted() -> u32 {
    t().p.muted
}
fn line_color() -> u32 {
    t().p.line
}

/// 等宽族名：皮的 `mono` 空着时用随包注册的那个真名。
///
/// 写死 `"JetBrainsMono"` 在默认皮上会 `failed to load font`（族名带空格），
/// 字回退成系统默认 —— 看着像「等宽没生效」，其实是名字错了。
fn mono() -> &'static str {
    let skin = t();
    if skin.mono.is_empty() {
        "JetBrains Mono"
    } else {
        skin.mono
    }
}

/// 右栏那一份「正在看的东西」：可能来自盘上的一条，也可能是还没落盘的草稿。
///
/// 把两种来源收成一副形状，`render_form` 就不用 `if creating` 分叉两次 ——
/// 分叉两次的下场是两个分支迟早长得不一样（一处改了字号另一处没改）。
#[derive(Debug, Clone)]
pub(crate) struct Detail {
    pub kind: ElementKind,
    pub id: String,
    pub name: String,
    pub desc: String,
    pub etag: Option<String>,
    /// 坏 JSON 的原文。
    pub detail: Option<String>,
    pub broken: bool,
    pub creating: bool,
    /// 盘上那份锁没锁。**只读** —— 改它只能走 `/lock`（`toggle_lock`）。
    pub locked: bool,
    /// Nous#33：这颗包是不是凭证包（`kind:"credential"`）—— 表单换一副字段。
    pub credential: bool,
    /// Nous#33：引擎回包里「引用它的订阅源」清单（`Some` 才画，`None` = 引擎没给）。
    pub credential_refs: Option<Vec<String>>,
}

/// 右栏画什么。两个视图看的是同一份 `draft`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    /// 表单：字段一行一个，能直接改。
    #[default]
    Form,
    /// JSON：整份原文，能直接改（保存时解析）。
    Json,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Form => "表单",
            Self::Json => "JSON",
        }
    }
}

/// 回包落地时，`draft` 跟不跟着盘上的内容走。
///
/// 「换一行」必须跟着换（否则左边看 A、右边改 B）；「同一行的刷新」（写完回来、
/// 409 之后重读）**不能**跟着换 —— 一次后台刷新就会把用户没保存的字吃掉，
/// 而保存成功后用旧快照回填会让刚存进去的字当场退回旧值（2026-11-24 真机踩过）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DraftPolicy {
    /// 换一条：`draft` = 盘上那一份。
    Reset,
    /// 还是那条：`draft` 一个字不动，只把 `base`（内容指纹）对齐到盘上。
    Keep,
}

/// 写动作的幂等锚。一次用户动作一个；重放同一个值引擎回第一次的回执（`坑.md` 99）。
fn new_request_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("desk-{n}-{}", std::process::id())
}

/// 元素库页的状态。所有字段都是「看一眼就懂」的：没有隐藏的第二份真相。
pub(crate) struct ElementState {
    /// `GET /v1/elements` 的回包。`None` = 还没拉到（或连不上）。
    pub data: Option<Elements>,
    pub loading: bool,
    /// 整页级的错（连不上 / 500）。单条坏 JSON 不写这里，它在行上。
    pub error: Option<String>,
    /// 当前选中：`(段, id)`。存 id 不存下标 —— 刷新之后行序会变。
    pub selected: Option<(ElementKind, String)>,
    pub mode: Mode,
    /// 正在编辑的那份 JSON。选中一条时从引擎回包抄进来。
    pub draft: Option<serde_json::Value>,
    /// `draft` 是从哪一版来的（写回的 `base`）。
    pub base: Option<String>,
    /// JSON 视图里解析失败的那一句（本地校验，不发请求）。
    pub json_error: Option<String>,
    pub saving: bool,
    /// 删除的二次确认（不可逆动作要多走一步）。
    pub confirm_delete: bool,
    /// 这一份是**还没落盘的草稿**（点了「新建」但还没保存）。
    ///
    /// 为什么不在点「新建」时就 POST：引擎的内容闸要求 `name` 非空，
    /// 先发一份 `name: ""` 过去只会换来一句「内容闸未过」，而且盘上会先落一个
    /// 半成品文件（用户没保存就退出 = 私库里多了个空组）。草稿只在内存里，
    /// 第一次「保存并提交」才 POST。
    pub creating: bool,
    /// 锁请求在路上（防连点两下：一个上锁一个解锁）。
    pub locking: bool,
    /// 中间列正在看哪个组的包（点组时设）。`None` = 中间列列全部包。
    pub focus_group: Option<String>,
    /// 窄窗（`TREE_FOLD_W` 以下）单栏下钻：`true` = 这一栏现在是「某组的包」。
    pub narrow_pkgs: bool,
    /// 有一次「必须重拉」被 `loading` 挡下了：这一轮回来再补一次。
    ///
    /// 写完之后的重拉不能被静默丢掉 —— 丢了界面上还是写之前那一版
    /// （点了「锁定」，顶栏还写着「锁定」，可盘上已经锁上了）。
    pub reload_pending: bool,

    pub search: Entity<InputState>,
    /// 新建草稿的 id（它是文件名，只在**还没落盘**时可改；落过盘就是只读的）。
    pub form_id: Entity<InputState>,
    pub form_name: Entity<InputState>,
    pub form_desc: Entity<InputState>,
    pub form_body: Entity<TextareaState>,
    /// 组的引用（`packages`），逗号分隔一行。**不是** chip 编辑器 —— 一行够用，
    /// 而 chip 编辑器要另写一套拖拽 / 删除的交互，收益不值。
    pub form_refs: Entity<InputState>,
    /// 包的标签（`tags`），逗号分隔一行。
    pub form_tags: Entity<InputState>,
    /// 凭证包的 HOST（Nous#33；空 = 不是凭证包，不用这几个框）。
    pub form_host: Entity<InputState>,
    /// 凭证包的类型（`ckind`：token / ssh-key / userpass / api-key）。
    pub form_ckind: Entity<InputState>,
    /// 凭证包的值 —— **只写**：新建时输真值，保存后这格变成「已保存」提示，不回读。
    pub form_value: Entity<TextareaState>,
    /// 凭证包的作用域（`scope`）。
    pub form_scope: Entity<InputState>,
    pub json: Entity<TextareaState>,
}

impl ElementState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        Self {
            data: None,
            loading: false,
            error: None,
            selected: None,
            mode: Mode::Form,
            draft: None,
            base: None,
            json_error: None,
            saving: false,
            confirm_delete: false,
            reload_pending: false,
            creating: false,
            locking: false,
            focus_group: None,
            narrow_pkgs: false,
            search: cx.new(|cx| InputState::new(window, cx).placeholder("搜 id / 名字 / 正文")),
            form_id: cx.new(|cx| InputState::new(window, cx).placeholder("frontend")),
            form_name: cx.new(|cx| InputState::new(window, cx)),
            form_desc: cx.new(|cx| InputState::new(window, cx)),
            form_body: cx.new(|cx| TextareaState::new(window, cx)),
            form_refs: cx.new(|cx| InputState::new(window, cx)),
            form_tags: cx.new(|cx| InputState::new(window, cx)),
            form_host: cx.new(|cx| InputState::new(window, cx).placeholder("github.com / git.acme.local")),
            form_ckind: cx.new(|cx| InputState::new(window, cx).placeholder("token / ssh-key / userpass / api-key")),
            form_value: cx.new(|cx| TextareaState::new(window, cx)),
            form_scope: cx.new(|cx| InputState::new(window, cx)),
            json: cx.new(|cx| TextareaState::new(window, cx)),
        }
    }

    /// 已拉过且没报错 —— 切回来不重拉（跟 `load_resources` 一个口径）。
    pub(crate) fn hydrated(&self) -> bool {
        self.data.is_some()
    }

    fn selected_element(&self) -> Option<&Element> {
        if self.creating {
            return None;
        }
        let (kind, id) = self.selected.as_ref()?;
        self.data.as_ref()?.find(*kind, id)
    }

    /// 右栏要画的那一份：盘上的元素，或者还没落盘的草稿。
    pub(crate) fn detail(&self) -> Option<Detail> {
        let (kind, id) = self.selected.as_ref()?;
        if self.creating {
            let draft = self.draft.as_ref()?;
            return Some(Detail {
                kind: *kind,
                id: id.clone(),
                name: str_field(draft, "name"),
                desc: str_field(draft, "desc"),
                etag: None,
                detail: None,
                broken: false,
                creating: true,
                locked: false,
                credential: draft.get("kind").and_then(serde_json::Value::as_str)
                    == Some("credential"),
                credential_refs: None,
            });
        }
        let element = self.data.as_ref()?.find(*kind, id)?;
        Some(Detail {
            kind: *kind,
            id: element.id.clone(),
            name: element.name().to_string(),
            desc: element.desc().unwrap_or_default().to_string(),
            etag: element.etag.clone(),
            detail: element.detail.clone(),
            broken: element.broken(),
            creating: false,
            locked: element.locked(),
            credential: element.is_credential(),
            // 引用清单不在这一层填（这里拿不到订阅表）：`Desktop::element_detail` 组装。
            credential_refs: None,
        })
    }


    /// 搜索词。唯一真相是这个 `InputState`，不另存一份。
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }
}

// ── 拉取 ───────────────────────────────────────────────────────────────

impl Desktop {
    /// Nous#33：右栏那份详情 + 凭证引用清单（从上游页那份订阅表数 —— 引擎 GET
    /// `sources.json` 的镜像，客户端不另存一份真相）。没拉过订阅表 = `None`（不画那段）。
    pub(crate) fn element_detail(&self) -> Option<Detail> {
        let mut detail = self.elements_state.detail()?;
        if detail.credential && !detail.creating {
            detail.credential_refs = self.upstream.sources.as_ref().map(|list| {
                list.iter()
                    .filter(|s| s.credential.as_deref() == Some(detail.id.as_str()))
                    .map(|s| s.name.clone())
                    .collect()
            });
        }
        Some(detail)
    }

    /// 切进元素库页：一份 GET 拉两段（引擎一次给全）。
    ///
    /// `force = true` 是「同一条的刷新」（写完 / 手动点刷新 / 写失败后重读）：
    /// 一定拉，且**不碰** `draft`（见 `DraftPolicy`）。
    pub(crate) fn load_elements(&mut self, force: bool, cx: &mut Context<Self>) {
        let policy = if force { DraftPolicy::Keep } else { DraftPolicy::Reset };
        self.fetch_elements(force, policy, cx);
    }

    /// 页头「刷新」：用户手动重读盘上那一份。
    ///
    /// 没有这个入口，盘上被别人改过之后删除会一直 409（`base` 停在旧快照上），
    /// 只能重启 App —— 2026-11-24 真机踩过。
    pub(crate) fn refresh_elements(&mut self, cx: &mut Context<Self>) {
        self.fetch_elements(true, DraftPolicy::Keep, cx);
    }

    /// 写失败（409 撞车 / 404 已经没了）之后：盘上那份和手上的 `base` 对不上了，
    /// 重读一次 **只对齐指纹**，用户手上的字一个不动。随后再点一次就按最新那份来 ——
    /// 不重读就只能重启 App。
    fn resync_after_write_error(&mut self, cx: &mut Context<Self>) {
        self.fetch_elements(true, DraftPolicy::Keep, cx);
    }

    fn fetch_elements(&mut self, force: bool, policy: DraftPolicy, cx: &mut Context<Self>) {
        if self.elements_state.loading {
            // 已经有一轮在路上了。`force` 的那一次不能就这么丢 —— 它是「写完之后的
            // 重拉」，丢了界面就停在写之前（点了锁定，顶栏还写着锁定）。记一笔，补在后头。
            // 那一轮回包同样是 `DraftPolicy::Keep`，落地时会把 `base` 对齐。
            if force {
                self.elements_state.reload_pending = true;
            }
            return;
        }
        if !force && self.elements_state.hydrated() {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.elements_state.error = Some("还没连上引擎 —— 去「≡ 更多」里重新连接".into());
            cx.notify();
            return;
        };
        self.elements_state.loading = true;
        self.elements_state.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = engine.elements().await;
            let _ = this.update(cx, |this, cx| {
                this.elements_state.loading = false;
                let again = std::mem::take(&mut this.elements_state.reload_pending);
                match result {
                    Ok(data) => {
                        this.elements_state.error = None;
                        // 选中项跨刷新保住：id 还在就留着，没了就清空（不猜「大概指哪条」）。
                        let keep = this
                            .elements_state
                            .selected
                            .as_ref()
                            .is_some_and(|(kind, id)| data.find(*kind, id).is_some());
                        if !keep {
                            this.elements_state.selected = None;
                            this.elements_state.draft = None;
                            this.elements_state.base = None;
                        }
                        this.elements_state.data = Some(data);
                        this.sync_forms(policy, cx);
                    }
                    Err(e) => this.elements_state.error = Some(format!("元素库：{e}")),
                }
                // 这一轮之后还有人等着要拉：现在没有在跑的了，补上。
                if again {
                    this.load_elements(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 选一条：抄进 `draft`，再把两个视图都对齐到它。
    pub(crate) fn select_element(
        &mut self,
        kind: ElementKind,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.elements_state.confirm_delete = false;
        self.elements_state.json_error = None;
        // 点回一条**盘上**的元素 = 放弃那份草稿（草稿只在内存里，没落盘就该丢掉）。
        self.elements_state.creating = false;
        if kind == ElementKind::Groups {
            self.elements_state.focus_group = Some(id.clone());
            self.elements_state.narrow_pkgs = true;
        }
        self.elements_state.selected = Some((kind, id));
        self.elements_state.mode = Mode::Form;
        self.sync_forms_windowed(DraftPolicy::Reset, window, cx);
        cx.notify();
    }

    /// 从当前选中项刷新 `draft` + 两个视图。选中项没了就清空。
    fn sync_forms(&mut self, policy: DraftPolicy, cx: &mut Context<Self>) {
        // 没有 window 的路径（后台刷新回来）只对齐 draft；文本框由 render 前的
        // `sync_forms_windowed` 补。少一次 set_value 不会丢数据 —— 它只是视图。
        // 草稿（`creating`）的 draft 是用户正在编辑的那一份，**不许**被「刷新选中项」
        // 覆盖成 None —— 那会让右栏瞬间退回空状态（新建时踩过）。
        if self.elements_state.creating {
            cx.notify();
            return;
        }
        let element = self.elements_state.selected_element().cloned();
        let state = &mut self.elements_state;
        state.base = element.as_ref().and_then(|e| e.etag.clone());
        if policy == DraftPolicy::Reset {
            state.draft = element.as_ref().and_then(|e| e.fields.clone());
        }
        cx.notify();
    }

    fn sync_forms_windowed(
        &mut self,
        policy: DraftPolicy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_forms(policy, cx);
        let creating_draft = self.elements_state.creating;
        let id_value = self
            .elements_state
            .selected
            .as_ref()
            .map(|(_, id)| id.clone())
            .unwrap_or_default();
        let (name, desc, body, refs, tags, host, ckind, value, scope, json) =
            match self.elements_state.draft.as_ref() {
                None => (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    "{}".into(),
                ),
                Some(fields) => (
                    str_field(fields, "name"),
                    str_field(fields, "desc"),
                    str_field(fields, "body"),
                    list_field(fields, "packages"),
                    list_field(fields, "tags"),
                    str_field(fields, "host"),
                    str_field(fields, "ckind"),
                    // 回读永远拿到 `***`（引擎打码）：这格**只写** —— 输入框里照实显示
                    // 那个哨兵，用户重贴真值时 `on_scalar` 就把它换掉。草稿里的真值不回显。
                    str_field(fields, "value"),
                    str_field(fields, "scope"),
                    serde_json::to_string_pretty(fields).unwrap_or_else(|_| "{}".into()),
                ),
            };
        // VALUE 只写：保存前已落盘的包不回填输入框 —— 那格显示「已保存 · 值在内核」。
        // 新建草稿才回填（用户正在输的那一份）。
        let value_fill = if creating_draft { value } else { String::new() };
        let st = &mut self.elements_state;
        st.form_id.update(cx, |s, cx| s.set_value(&id_value, window, cx));
        st.form_name.update(cx, |s, cx| s.set_value(&name, window, cx));
        st.form_desc.update(cx, |s, cx| s.set_value(&desc, window, cx));
        st.form_body.update(cx, |s, cx| s.set_value(&body, window, cx));
        st.form_refs.update(cx, |s, cx| s.set_value(&refs, window, cx));
        st.form_tags.update(cx, |s, cx| s.set_value(&tags, window, cx));
        st.form_host.update(cx, |s, cx| s.set_value(&host, window, cx));
        st.form_ckind.update(cx, |s, cx| s.set_value(&ckind, window, cx));
        st.form_value.update(cx, |s, cx| s.set_value(&value_fill, window, cx));
        st.form_scope.update(cx, |s, cx| s.set_value(&scope, window, cx));
        st.json.update(cx, |s, cx| s.set_value(&json, window, cx));
        cx.notify();
    }

    /// 切视图。切到 JSON 时从 `draft` 重新序列化（不回读表单输入框）。
    pub(crate) fn set_element_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.elements_state.mode == mode {
            return;
        }
        self.elements_state.mode = mode;
        if mode == Mode::Json {
            if let Some(fields) = self.elements_state.draft.as_ref() {
                let text = serde_json::to_string_pretty(fields).unwrap_or_else(|_| "{}".into());
                self.elements_state.json.update(cx, |s, cx| s.set_value(&text, window, cx));
            }
            self.elements_state.json_error = None;
        }
        cx.notify();
    }

    /// 保存并提交：PUT（有 `base` 就是 If-Match）。成功 / 失败都回一句话。
    pub(crate) fn save_element(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.elements_state.saving {
            return;
        }
        // 锁着的元素不发请求：引擎会回 423，但让人填完一屏再被拒不是体验。
        // （真正的拦截仍在引擎 —— 这里只是不白跑一趟。）
        if self.elements_state.detail().is_some_and(|d| d.locked) {
            self.notify(
                "已锁定：先点顶栏的「解锁」再改",
                crate::app::NoticeKind::Error,
                cx,
            );
            return;
        }
        let Some((kind, id)) = self.elements_state.selected.clone() else {
            return;
        };
        // JSON 视图下先以文本框为准（用户可能在那一栏改过，又没切回表单）。
        if self.elements_state.mode == Mode::Json {
            let text = self.elements_state.json.read(cx).value().to_string();
            match parse_draft(&text) {
                Ok(v) => {
                    self.elements_state.draft = Some(v);
                    self.elements_state.json_error = None;
                }
                Err(e) => {
                    // 本地就拦住：一份坏 JSON 发出去，引擎只会回 400，
                    // 而 400 的那句话远不如编辑器里这行字好懂。
                    self.elements_state.json_error = Some(e);
                    cx.notify();
                    return;
                }
            }
        }
        let Some(fields) = self.elements_state.draft.clone() else {
            return;
        };
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", crate::app::NoticeKind::Error, cx);
            return;
        };
        let base = self.elements_state.base.clone();
        let creating = self.elements_state.creating;
        let request_id = new_request_id();
        self.elements_state.saving = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            // 草稿 → 新建（201）；落过盘的 → 覆盖写（带 If-Match）。
            let result = if creating {
                engine.element_create(kind, &fields, Some(&request_id)).await
            } else {
                engine
                    .element_put(kind, &id, &fields, base.as_deref(), Some(&request_id))
                    .await
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.elements_state.saving = false;
                match result {
                    Ok(receipt) => {
                        this.elements_state.creating = false;
                        let id = receipt.id.clone();
                        this.elements_state.selected = Some((kind, id.clone()));
                        // 回执就是真相：就地并进清单（新 etag + 刚发出去的内容），
                        // 然后才异步重拉。等 GET 回来再对齐的话，`load_elements` 还没落地，
                        // 下面那次回填读到的还是旧快照 —— 刚存进去的字当场退回旧值，
                        // 再敲一个字就把上一次的保存静默吃掉（2026-11-24 真机踩过）。
                        if let Some(data) = this.elements_state.data.as_mut() {
                            apply_written(data, kind, &id, &fields, receipt.etag.as_deref());
                        }
                        this.elements_state.base = receipt.etag.clone();
                        this.elements_state.draft = Some(fields);
                        this.notice_element(
                            &receipt,
                            if creating { "已新建" } else { "已保存" },
                            cx,
                        );
                        // 刷 `resolved` / 仓状态（写完之后断链可能变了），draft 一个字不动。
                        this.load_elements(true, cx);
                        // 表单重新按 draft 回填：JSON 视图里改完再切回来时，输入框不能是旧的。
                        this.sync_forms_windowed(DraftPolicy::Keep, window, cx);
                    }
                    Err(e) => {
                        // 409 = 盘上那一版和手上的 `base` 对不上（别人改过）。
                        // 只有一个解：**重读盘上的指纹**，再把引擎原话加一句「接下来怎么办」。
                        // 不重读就永远 409，只能重启 App（2026-11-24 真机踩过）。
                        if engine_status(&e) == Some(409) {
                            this.resync_after_write_error(cx);
                            this.notify(
                                conflict_hint(&e, "保存并提交"),
                                crate::app::NoticeKind::Error,
                                cx,
                            );
                        } else {
                            this.notify_error(&e, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 新建：在当前段里造一份最小合法 JSON。`id` 先给个占位，用户自己改。
    pub(crate) fn new_element(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 没选中就按「组优先」—— 左清单第一段就是组。
        let kind = self
            .elements_state
            .selected
            .as_ref()
            .map(|(k, _)| *k)
            .unwrap_or(ElementKind::Groups);
        let id = unused_id(kind, self.elements_state.data.as_ref());
        let fields = match kind {
            ElementKind::Groups => serde_json::json!({
                "id": id,
                "name": "",
                "desc": "",
                "packages": [],
            }),
            ElementKind::Packages => serde_json::json!({
                "id": id,
                "name": "",
                "kind": "prompt",
                "desc": "",
                "body": "",
                "tags": [],
            }),
        };
        self.begin_draft(kind, id, fields, window, cx);
    }

    /// Nous#33：从订阅表单跳过来新建一颗**凭证包**草稿（`kind:"credential"`）。
    /// 与 [`Self::new_element`] 同一条路，只是 seed 是凭证的：`value` 留空 ——
    /// 保存前引擎试探（5s，探不过停在这页显示 400 原因），存进去后值永远不回读。
    /// `host` / `ckind` 先给骨架，用户自己改。
    pub(crate) fn new_credential_package(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut id = format!(
            "{}-credential",
            unused_id(ElementKind::Packages, self.elements_state.data.as_ref())
        );
        id.truncate(64); // 引擎的 id 上限；占位太长就截，真名用户自己起
        let fields = serde_json::json!({
            "id": id,
            "name": "",
            "kind": "credential",
            "desc": "",
            "host": "",
            "ckind": "token",
            "scope": "",
            "tags": [],
            "value": "",
        });
        self.begin_draft(ElementKind::Packages, id, fields, window, cx);
    }

    /// 三条新建路共用的落地动作：选中那份草稿、表单对齐到它。
    fn begin_draft(
        &mut self,
        kind: ElementKind,
        id: String,
        fields: serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let st = &mut self.elements_state;
        st.selected = Some((kind, id));
        st.draft = Some(fields);
        st.base = None;
        st.creating = true;
        st.mode = Mode::Form;
        st.json_error = None;
        st.confirm_delete = false;
        self.sync_forms_windowed(DraftPolicy::Reset, window, cx);
        cx.notify();
    }

    /// 删除（二次确认之后）。不可逆：走 DELETE，`base` 一起带上防误删别人的新版。
    pub(crate) fn delete_element(&mut self, cx: &mut Context<Self>) {
        let Some((kind, id)) = self.elements_state.selected.clone() else {
            return;
        };
        if self.elements_state.creating {
            return;
        }
        if self.elements_state.detail().is_some_and(|d| d.locked) {
            self.notify(
                "已锁定：删不掉，先点顶栏的「解锁」",
                crate::app::NoticeKind::Error,
                cx,
            );
            self.elements_state.confirm_delete = false;
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", crate::app::NoticeKind::Error, cx);
            return;
        };
        let base = self.elements_state.base.clone();
        let request_id = new_request_id();
        self.elements_state.confirm_delete = false;
        self.elements_state.saving = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = engine
                .element_delete(kind, &id, base.as_deref(), Some(&request_id))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.elements_state.saving = false;
                match result {
                    Ok(receipt) => {
                        this.notify(
                            receipt.summary_deleted(),
                            crate::app::NoticeKind::Info,
                            cx,
                        );
                        // 就地摘掉：不等 GET，左清单当场就不该再有这一行。
                        if let Some(data) = this.elements_state.data.as_mut() {
                            remove_written(data, kind, &id);
                        }
                        if this
                            .elements_state
                            .selected
                            .as_ref()
                            .is_some_and(|(_, sel)| sel == &id)
                        {
                            this.elements_state.selected = None;
                            this.elements_state.draft = None;
                            this.elements_state.base = None;
                        }
                        // 刷 `resolved` / 仓状态（删掉一个包，引用它的组就多一条断链）。
                        this.load_elements(true, cx);
                    }
                    Err(e) => {
                        match engine_status(&e) {
                            // 409 = 盘上别人改过；404 = 已经被别人删了。
                            // 两种都只有一个解：重读指纹 / 重拉清单，然后让人再点一次。
                            Some(409) | Some(404) => {
                                this.resync_after_write_error(cx);
                                this.notify(
                                    conflict_hint(&e, "删除"),
                                    crate::app::NoticeKind::Error,
                                    cx,
                                );
                            }
                            _ => this.notify_error(&e, cx),
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Nous#33：从别页（订阅表单 / 死链红框）跳去元素页新建一颗凭证包。
    /// 元素页没拉过就先拉一次（草稿要占一行，拉过列表才看得见）。
    pub(crate) fn go_elements_new_credential(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(crate::app::Tab::Elements, cx);
        if !self.elements_state.hydrated() {
            self.load_elements(false, cx);
        }
        self.new_credential_package(window, cx);
    }

    /// Nous#33：从订阅表单跳去元素页新建一个**组**（组名 = 域，凭证包要挂进去）。
    pub(crate) fn go_elements_new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(crate::app::Tab::Elements, cx);
        if !self.elements_state.hydrated() {
            self.load_elements(false, cx);
        }
        self.new_element(window, cx);
    }

    /// Nous#33：从死链红框（`auth-failed`）跳去元素页看/补那颗凭证包。
    /// 包不在库里（被删了）就落到普通打开 —— 元素页自己会说「不在了」。
    pub(crate) fn go_elements_credential(
        &mut self,
        pkg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_tab(crate::app::Tab::Elements, cx);
        if !self.elements_state.hydrated() {
            self.load_elements(false, cx);
        }
        // 在库里就直选那一条；不在就开一颗同名草稿（补一颗新的）。
        let known = self
            .elements_state
            .data
            .as_ref()
            .is_some_and(|d| d.find(ElementKind::Packages, pkg).is_some());
        if known {
            self.select_element(ElementKind::Packages, pkg.to_string(), window, cx);
        } else {
            self.new_credential_package(window, cx);
        }
    }

    /// 上锁 / 解锁。
    ///
    /// 锁在**引擎**（`locked` 写进那份 JSON 并提交），这里只发一个请求；
    /// 成功后把本地 `draft` 的 `locked` 也改掉 —— 不然重新拉取回来之前
    /// 一保存就会把旧值回写，引擎会以 `400` 拒掉（“锁只能由 /lock 改”）。
    pub(crate) fn toggle_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.elements_state.locking {
            return;
        }
        let Some((kind, id)) = self.elements_state.selected.clone() else {
            return;
        };
        if self.elements_state.creating {
            return;
        }
        // 目标状态从盘上那份推出来，不在本地存一份「现在是开是关」。
        let Some(locked_now) = self
            .elements_state
            .selected_element()
            .map(nous_engine::Element::locked)
        else {
            return;
        };
        let target = !locked_now;
        let base = self.elements_state.base.clone();
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", crate::app::NoticeKind::Error, cx);
            return;
        };
        let request_id = new_request_id();
        self.elements_state.locking = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = engine
                .element_lock(kind, &id, target, base.as_deref(), Some(&request_id))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.elements_state.locking = false;
                match result {
                    Ok(receipt) => {
                        if let Some(map) = this
                            .elements_state
                            .draft
                            .as_mut()
                            .and_then(|draft| draft.as_object_mut())
                        {
                            map.insert("locked".into(), serde_json::Value::Bool(target));
                        }
                        this.notify(
                            match receipt.commit.as_deref() {
                                Some(_) if target => "已锁定 · 现在改不了也删不掉",
                                Some(_) => "已解锁",
                                None => "锁定状态没变",
                            },
                            crate::app::NoticeKind::Info,
                            cx,
                        );
                        // 重新拉一次：拿到新的 etag（`base`）与别人的可能改动。
                        this.load_elements(true, cx);
                        this.sync_forms_windowed(DraftPolicy::Keep, window, cx);
                    }
                    Err(e) => {
                        // 失败 ≠ 没发生：请求可能已经在引擎那边提交了，只是回执没回来
                        // （超时、连接断、引擎重启）。界面这时候最怕「本地替盘上做主」，
                        // 所以一个键都不改 —— 重新拉一次，让盘上那份说了算。
                        this.notify_error(&e, cx);
                        this.load_elements(true, cx);
                        this.sync_forms_windowed(DraftPolicy::Keep, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 手动补推。推不上去不改本地提交 —— 回执里 `pushed` 说清楚就行。
    pub(crate) fn push_elements(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", crate::app::NoticeKind::Error, cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = engine.elements_push().await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(push) => {
                        let text = match push.pushed.as_deref() {
                            Some("ok") => "已推送".to_string(),
                            Some(other) => format!("推送没成：{other}（本地提交还在）"),
                            None => "推送：引擎没说结果".to_string(),
                        };
                        this.notify(text, crate::app::NoticeKind::Info, cx);
                        this.load_elements(true, cx);
                    }
                    Err(e) => this.notify_error(&e, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 写回执翻译成一句人话。`commit: null` 不是错误（内容没变 / 重放）。
    fn notice_element(&mut self, receipt: &ElementReceipt, verb: &str, cx: &mut Context<Self>) {
        self.notify(receipt.summary(verb), crate::app::NoticeKind::Info, cx);
    }
}

// ── 回执并进清单 ─────────────────────────────────────────────────────

/// 引擎错误里的 HTTP 状态码。网络层错误（reqwest）没有码，返 `None` ——
/// 那种失败不可能是「盘上被改过」，不该走冲突分支。
pub(crate) fn engine_status(err: &EngineError) -> Option<u16> {
    match err {
        EngineError::Engine { status, .. } => Some(*status),
        _ => None,
    }
}

/// 冲突时给用户的那句话：引擎原话只说清「为什么」，后面补一句「接下来怎么办」。
///
/// 分两行而不是接在括号里：引擎那句（「先重新打开这个文件，再存一次」）说的是
/// **保存**的路子，而删除时它读起来跟后半句打架。原话照引，另起一行说我们做了什么。
/// 重读已由 `resync_after_write_error` 做了 —— 「再点一次」是真的能成，不是安慰话
/// （唯一例外：那一瞬间正好已经在拉清单，那一次回包会替我们对齐，见 `fetch_elements`）。
pub(crate) fn conflict_hint(err: &EngineError, action: &str) -> String {
    match engine_status(err) {
        Some(404) => format!("{err}\n（已经重新读取清单，这一行不在了）"),
        _ => format!("{err}\n（已重新读取盘上最新版本 —— 再点一次「{action}」就按最新那份来）"),
    }
}

/// 写成功之后把回执**就地**并进清单：那条元素换成刚发出去的内容 + 回执给的指纹。
///
/// 为什么不等 `GET`：`load_elements` 是异步的，它落地之前页面上还是旧快照，
/// 而回填表单读的是 `draft` / `data` —— 拿旧快照回填，刚存进去的字当场退回旧值，
/// 再敲一个字就成了「旧值 + 新字」，把上一次的保存静默吃掉（2026-11-24 真机踩过）。
///
/// `etag` 为 `None`（引擎没给）时指纹留空，下一次写就是「不带 `base` 的写」：
/// 宁可多一次冲突，也不编一个假指纹。
pub(crate) fn apply_written(
    data: &mut Elements,
    kind: ElementKind,
    id: &str,
    fields: &serde_json::Value,
    etag: Option<&str>,
) {
    let item = Element {
        kind: kind.dir().to_string(),
        id: id.to_string(),
        fields: Some(fields.clone()),
        etag: etag.map(str::to_string),
        state: "ok".to_string(),
        detail: None,
        path: None,
        cred: None,
        extra: Default::default(),
    };
    let section = match kind {
        ElementKind::Groups => &mut data.groups,
        ElementKind::Packages => &mut data.packages,
    };
    match section.iter_mut().find(|e| e.id == id) {
        Some(slot) => *slot = item,
        None => {
            section.push(item);
            // 引擎按 id 排序给（`scan_items`）；新建插进来也跟上，否则下次刷新行会跳。
            section.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }
}

/// 删成功之后立刻从清单里摘掉（不等刷新）。
pub(crate) fn remove_written(data: &mut Elements, kind: ElementKind, id: &str) {
    let section = match kind {
        ElementKind::Groups => &mut data.groups,
        ElementKind::Packages => &mut data.packages,
    };
    section.retain(|e| e.id != id);
}

// ── draft 的小工具 ─────────────────────────────────────────────────────

/// 表单里改了一个标量键（`name` / `desc` / `body`）。
pub(crate) fn on_scalar(desk: &mut Desktop, key: &str, value: String) {
    if let Some(draft) = desk.elements_state.draft.as_mut() {
        set_scalar(draft, key, value);
    }
}

/// 草稿的 `id`（= 文件名）改了：`draft.id` 与选中项一起改，不然保存后选中项指向旧 id。
pub(crate) fn on_id(desk: &mut Desktop, value: String) {
    if !desk.elements_state.creating {
        return;
    }
    let id = value.trim().to_string();
    if let Some(draft) = desk.elements_state.draft.as_mut() {
        set_scalar(draft, "id", id.clone());
    }
    if let Some((kind, _)) = desk.elements_state.selected.clone() {
        desk.elements_state.selected = Some((kind, id));
    }
}

/// 表单里改了一个数组（`packages` / `tags`，逗号分隔一行）。
pub(crate) fn on_list(desk: &mut Desktop, key: &str, value: String) {
    if let Some(draft) = desk.elements_state.draft.as_mut() {
        set_list(draft, key, value);
    }
}

/// JSON 编辑框改了：解析成功就换 `draft`，失败只记一句（保存时才拦）。
///
/// 不在这里每帧拦 —— 输入到一半一定不合法，红了只会让人以为已经出错。
pub(crate) fn on_json(desk: &mut Desktop, text: &str) {
    match parse_draft(text) {
        Ok(v) => {
            desk.elements_state.draft = Some(v);
            desk.elements_state.json_error = None;
        }
        Err(e) => desk.elements_state.json_error = Some(e),
    }
}

/// 只覆盖一个标量键：`draft` 里别的键（包括引擎新加的未知键）一个不动。
///
/// 空串**不删键**：`desc: ""` 与「没有 desc」是两件事，删不删由用户决定
/// （AGENTS：服务端一个键都不删，客户端也别替它删）。非对象就原样不动 ——
/// 那不是合法的元素，保存时引擎会给准确的那句话。
pub(crate) fn set_scalar(fields: &mut serde_json::Value, key: &str, value: String) {
    if let Some(map) = fields.as_object_mut() {
        map.insert(key.to_string(), serde_json::Value::String(value));
    }
}

/// 逗号分隔的一行 → 数组。中文逗号也认（输入法就在中文状态）。
pub(crate) fn set_list(fields: &mut serde_json::Value, key: &str, value: String) {
    if let Some(map) = fields.as_object_mut() {
        let items: Vec<serde_json::Value> = value
            .split([',', '，'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::Value::String(s.to_string()))
            .collect();
        map.insert(key.to_string(), serde_json::Value::Array(items));
    }
}

/// JSON 原文 → `draft`。失败的那句话带行号（serde 自己给），不改写成自造文案。
pub(crate) fn parse_draft(text: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str::<serde_json::Value>(text).map_err(|e| format!("JSON 解析失败：{e}"))
}

fn str_field(fields: &serde_json::Value, key: &str) -> String {
    fields
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn list_field(fields: &serde_json::Value, key: &str) -> String {
    fields
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// 新建时先占一个没人用的 id：`new-group` / `new-group-2` …
///
/// （JSON 视图里写成数组 / 标量也照发：元素本来就是一个对象，非对象由引擎回 400 ——
/// 那句话比客户端自造的更准，这里不预先「修」用户的输入。）
pub(crate) fn unused_id(kind: ElementKind, data: Option<&Elements>) -> String {
    let base = match kind {
        ElementKind::Groups => "new-group",
        ElementKind::Packages => "new-package",
    };
    let taken = |candidate: &str| {
        data.is_some_and(|d| d.find(kind, candidate).is_some())
    };
    if !taken(base) {
        return base.to_string();
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    base.to_string()
}

// ── 渲染 ───────────────────────────────────────────────────────────────

pub(crate) fn render(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.elements_state;
    let mut root = div().flex().flex_row().flex_1().h_full().min_w(t().d(0.));
    // 宽窗三栏（组 180 / 包 220 / 详情）；窄窗单栏下钻（组 ↔ 某组的包，280），详情不变。
    // 判据与模板页同一个 `TREE_FOLD_W`（`desk.narrow` 在同一帧里先算好）。
    root = if desk.narrow {
        let col = if st.narrow_pkgs && st.focus_group.is_some() {
            render_col(desk, ElementKind::Packages, NARROW_COL_W, true, cx)
        } else {
            render_col(desk, ElementKind::Groups, NARROW_COL_W, false, cx)
        };
        root.child(col)
    } else {
        root.child(render_col(desk, ElementKind::Groups, GROUP_COL_W, false, cx))
            .child(render_col(desk, ElementKind::Packages, PKG_COL_W, false, cx))
    };
    root = root.child(render_detail(desk, cx));
    if st.confirm_delete {
        return div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .h_full()
            .min_w(t().d(0.))
            .child(root)
            .child(render_delete_confirm(desk, cx))
            .into_any_element();
    }
    root.into_any_element()
}

/// 宽窗三栏的组列 / 包列宽（demo elements-groups 方案 A，980 下详情还剩约 524）。
const GROUP_COL_W: f32 = 180.;
const PKG_COL_W: f32 = 220.;
/// 窄窗单栏下钻的那一栏宽（方案 B）。
const NARROW_COL_W: f32 = 280.;

/// 包列要列哪些 id：聚焦了组就是那组引用的（含断链），否则全部包。
///
/// 纯函数（不碰 `Desktop`），好测：顺序照组里 JSON 的写法，断链的 id 也在里面 ——
/// 「盘上没有」是**列的时候**才发现的事（列表里给它一行红的），不是过滤掉。
pub(crate) fn pkg_scope(data: Option<&Elements>, focus: Option<&str>) -> Option<Vec<String>> {
    let g = focus?;
    let group = data?.find(ElementKind::Groups, g)?;
    Some(group.packages().into_iter().map(str::to_string).collect())
}

/// 一列：组列或包列。段的标题上带条数 —— 空着也显示（「0 个包」是信息）。
fn render_col(
    desk: &Desktop,
    only: ElementKind,
    width: f32,
    back: bool,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let st = &desk.elements_state;
    let q = st.query(cx);
    let data = st.data.as_ref();

    let mut col = div()
        .w(t().d(width))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_r(t().d(1.))
        .border_color(rgb(line_color()))
        .bg(rgb(t().p.list_bg));

    col = col.child(
        div().px(t().d(12.)).pt(t().d(12.)).pb(t().d(6.)).child(
            Input::new(&st.search)
                .small()
                .cleanable(true)
                .prefix(
                    Icon::new(IconName::Search)
                        .text_color(rgb(t().p.faint))
                        .size(t().d(14.)),
                ),
        ),
    );

    // 整页级理由分两个来源：这一页自己的（401 / 500 / JSON 不像话）和全局连接错误。
    // 全局那句必须也显示 —— 否则连不上引擎时这一页只是一张空表，看着像「私库是空的」。
    let page_error = st.error.as_deref().or(desk.error.as_deref());
    if let Some(err) = page_error {
        col = col.child(
            div()
                .mx(t().d(12.))
                .my(t().d(8.))
                .p(t().d(10.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.to_string()),
        );
    }

    let mut list = div()
        .id("elements-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(t().d(0.))
        .overflow_y_scroll()
        .px(t().d(8.))
        .pb(t().d(16.));

    // 还没拉到：给一句人话。两个「—」不够 —— 冷启动连引擎那一两秒不能看着像坏了
    //（有错的时候上面已经有红字，不重复说）。
    if data.is_none() && st.error.is_none() {
        list = list.child(
            div()
                .px(t().d(10.))
                .pt(t().d(14.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.faint))
                .child("正在读取私库…"),
        );
    }

    if back {
        list = list.child(
            div()
                .id("el-narrow-back")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.elements_state.narrow_pkgs = false;
                    cx.notify();
                }))
                .px(t().d(10.))
                .pt(t().d(10.))
                .text_size(t().fs(12.))
                .text_color(rgb(text_color()))
                .hover(|el| el.text_color(rgb(t().p.accent)))
                .child("‹ 组"),
        );
    }
    let scope = if only == ElementKind::Packages {
        pkg_scope(data, st.focus_group.as_deref())
    } else {
        None
    };
    for kind in [only] {
        let rows: Vec<&Element> = data
            .map(|d| match (&scope, kind) {
                (Some(ids), ElementKind::Packages) => ids
                    .iter()
                    .filter_map(|id| d.find(kind, id))
                    .filter(|e| matches_query(e, &q))
                    .collect(),
                _ => d
                    .section(kind)
                    .iter()
                    .filter(|e| matches_query(e, &q))
                    .collect(),
            })
            .unwrap_or_default();
        // `None` = 还没拉过。不能当成 0：冷启动连引擎那一两秒里页面会把
        // 「组 · 0 / 还没有组」画出来，看着像「私库是空的」（2026-11-24 冷启动截图）。
        let total = match (&scope, kind) {
            (Some(ids), ElementKind::Packages) => Some(ids.len()),
            _ => data.map(|d| d.section(kind).len()),
        };
        // 还没落盘的草稿不在引擎回包里，但它必须占一行 —— 否则点了「新建」，
        // 左列看不出发生了什么（选中的高亮也不见了）。
        if st.creating
            && st.selected.as_ref().is_some_and(|(k, _)| *k == kind)
            && q.is_empty()
        {
            list = list.child(draft_row(desk, cx));
        }
        let empty = rows.is_empty();
        let scope_name = if kind == ElementKind::Packages {
            st.focus_group.as_ref().and_then(|g| {
                data.and_then(|d| d.find(ElementKind::Groups, g))
                    .map(|g| g.name().to_string())
            })
        } else {
            None
        };
        list = list.child(section_cap(kind, total, rows.len(), &q, scope_name.as_deref(), cx));
        for row in rows {
            list = list.child(element_row(kind, row, st, desk, cx));
        }
        // 组里引用了、盘上没有的包：照样占一行、标红（断链要在列表里看得见）。
        if let (Some(ids), ElementKind::Packages, Some(d)) = (&scope, kind, data) {
            for id in ids.iter().filter(|id| d.find(kind, id).is_none()) {
                if !q.is_empty() && !id.to_lowercase().contains(&q) {
                    continue;
                }
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(8.))
                        .px(t().d(10.))
                        .py(t().d(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(t().d(0.))
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.danger))
                                .child(id.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(t().fs(10.))
                                .text_color(rgb(t().p.danger))
                                .child("断链"),
                        ),
                );
            }
        }
        if empty && q.is_empty() && total == Some(0) {
            list = list.child(
                div()
                    .px(t().d(10.))
                    .pb(t().d(8.))
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.faint))
                    .child(match kind {
                        ElementKind::Groups => "还没有组。放一个 groups/<id>.json 进私库，或点「新建」。",
                        ElementKind::Packages => "还没有包。",
                    }),
            );
        }
    }

    col.child(list).child(render_repo_foot(desk, cx)).into_any_element()
}

/// 草稿那一行：`（草稿）` + 用户正在起的 id。
fn draft_row(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.elements_state;
    let kind = st.selected.as_ref().map(|(k, _)| *k).unwrap_or(ElementKind::Groups);
    let id = st.selected.as_ref().map(|(_, id)| id.clone()).unwrap_or_default();
    div()
        .id("el-row-draft")
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            let Some((kind, id)) = this.elements_state.selected.clone() else {
                return;
            };
            this.select_element(kind, id, window, cx);
        }))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(10.))
        .py(t().d(6.))
        .rounded(t().r(6.))
        .relative()
        .bg(rgb(t().p.selected))
        .child(
            div()
                .absolute()
                .left_0()
                .top(t().d(6.))
                .bottom(t().d(6.))
                .w(t().d(2.))
                .rounded(t().r(2.))
                .bg(rgb(t().p.accent)),
        )
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(if kind == ElementKind::Groups { 12.5 } else { 11.5 }))
                .text_color(rgb(t().p.accent))
                .child(if id.is_empty() { "（没填 id）".to_string() } else { id }),
        )
        .child(
            div()
                .flex_none()
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.warn))
                .child("草稿"),
        )
        .into_any_element()
}

/// 段标题：`组 · 3` / `组 · 1/3`（搜过） / `组 · —`（还没拉到）。
///
/// 还没读到就别写 0：「0 个组」是「私库是空的」这个断言，冷启动那一两秒里它不成立
/// 而页面照说（2026-11-24 冷启动截图：「组 · 0」+「还没有组」）。
pub(crate) fn section_label(
    kind: ElementKind,
    total: Option<usize>,
    shown: usize,
    q: &str,
) -> String {
    match (total, q.is_empty()) {
        (None, _) => format!("{} · —", kind.label()),
        (Some(total), true) => format!("{} · {total}", kind.label()),
        (Some(total), false) => format!("{} · {shown}/{total}", kind.label()),
    }
}

fn section_cap(
    kind: ElementKind,
    total: Option<usize>,
    shown: usize,
    q: &str,
    scope: Option<&str>,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let label = section_label(kind, total, shown, q);
    let mut cap = div()
        .px(t().d(10.))
        .pt(t().d(14.))
        .pb(t().d(6.))
        .flex()
        .items_center()
        .gap(t().d(6.))
        .text_size(t().fs(10.))
        .text_color(rgb(t().p.faint))
        .child(div().flex_1().min_w(t().d(0.)).child(label));
    // 只看一个组的包时给一条「全部」：不点回去，那些没被任何组引用的包就永远看不见了。
    if let Some(group) = scope {
        cap = cap
            .child(div().flex_none().child(format!("{group} 的")))
            .child(
                div()
                    .id("el-pkg-all")
                    .flex_none()
                    .text_color(rgb(t().p.accent))
                    .hover(|el| el.text_color(rgb(text_color())))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.elements_state.focus_group = None;
                        cx.notify();
                    }))
                    .child("全部 ›"),
            );
    }
    cap.into_any_element()
}

fn matches_query(e: &Element, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {}",
        e.id,
        e.name(),
        e.desc().unwrap_or_default(),
        e.body().unwrap_or_default()
    )
    .to_lowercase();
    hay.contains(q)
}

/// 一行。组 / 包同一副骨架，靠缩进 + 字号分两层（照 demo 01），不画两套组件。
fn element_row(
    kind: ElementKind,
    e: &Element,
    st: &ElementState,
    desk: &Desktop,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let on = st
        .selected
        .as_ref()
        .is_some_and(|(k, id)| *k == kind && id == &e.id);
    let broken = e.broken();
    // 组里引用了不存在的包：这一行也该红（不然「这组是坏的」要在点进去之后才知道）。
    let dangling = kind == ElementKind::Groups
        && desk
            .elements_state
            .data
            .as_ref()
            .map(|d| !d.resolved.missing_in(&e.id).is_empty())
            .unwrap_or(false);

    // Nous#33：组名 ≠ 包 host 的凭证包挂在这组里（引擎判的 `mismatched`）。
    // Desk 只消费不自己判；和断链同款红，行尾多一句说明（形状照断链的红字）。
    let mismatched = kind == ElementKind::Groups
        && desk
            .elements_state
            .data
            .as_ref()
            .map(|d| !d.resolved.mismatched_in(&e.id).is_empty())
            .unwrap_or(false);

    let name_color = if broken || dangling || mismatched {
        t().p.danger
    } else if on {
        t().p.accent
    } else if kind == ElementKind::Groups {
        text_color()
    } else {
        t().p.text_2
    };

    // 状态灯（Nous#33）：凭证包行首那颗点，引擎现算（不进 JSON）。
    // 回包里没有 `credential` 块（老引擎 / faux）= 不画 —— 不在客户端猜 ready/expired。
    let cred_dot = if kind == ElementKind::Packages && e.is_credential() {
        e.credential().map(|c| {
            let color = if c.is_ready() { t().p.ok } else { t().p.warn };
            div()
                .w(t().d(6.))
                .h(t().d(6.))
                .rounded(t().r(3.))
                .flex_none()
                .bg(rgb(color))
        })
    } else {
        None
    };

    // 行尾：组给「引用数」，包给类型标签（`提示词` / `清单` / 凭证类型，…）。
    let tail = match kind {
        ElementKind::Groups => format!("{}", e.packages().len()),
        ElementKind::Packages => {
            if e.is_credential() {
                crate::upstream::credential_kind_label(e.ckind())
            } else {
                match e.package_kind() {
                    Some("prompt") => "提示词".to_string(),
                    Some("checklist") => "清单".to_string(),
                    Some(other) => other.to_string(),
                    None => String::new(),
                }
            }
        }
    };

    let id = e.id.clone();
    div()
        .id(ElementId::Name(format!("el-row-{kind:?}-{}", e.id).into()))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.select_element(kind, id.clone(), window, cx);
        }))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(10.))
        .py(t().d(6.))
        .rounded(t().r(6.))
        .relative()
        .when(on, |el| el.bg(rgb(t().p.selected)))
        .hover(|el| el.bg(rgb(t().p.hover)))
        // 选中时左边一条强调色竖线（demo 01）。用绝对定位的小块画，
        // 不画 `border_l` —— 圆角盒子上只画左边框，四条角会拱成「[」的形状。
        .when(on, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(t().d(6.))
                    .bottom(t().d(6.))
                    .w(t().d(2.))
                    .rounded(t().r(2.))
                    .bg(rgb(t().p.accent)),
            )
        })
        // 状态灯在名字前面（凭证包专属；别的包不占这位）。
        .when_some(cred_dot, |el, dot| el.child(dot))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(if kind == ElementKind::Groups { 12.5 } else { 11.5 }))
                .text_color(rgb(name_color))
                .child(e.name().to_string()),
        )
        // 锁标：一眼看出哪几条动不了（不看详情也能知道）。
        .when(e.locked(), |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(t().fs(9.5))
                    .text_color(rgb(t().p.warn))
                    .child("锁"),
            )
        })
        .child(
            div()
                .flex_none()
                .text_size(t().fs(10.))
                .text_color(
                    rgb(if broken || dangling || mismatched { t().p.danger } else { t().p.faint }),
                )
                .child(if broken {
                    "坏 JSON".to_string()
                } else if mismatched {
                    // 一行说明，照断链那行的口径：引擎判的，只报不代做。
                    String::from("凭证包组名 ≠ 域")
                } else {
                    tail
                }),
        )
        .into_any_element()
}

/// 左下角那行：私库路径 + git 三态。没装配就直接说怎么装。
fn render_repo_foot(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let repo = desk.elements_state.data.as_ref().map(|d| &d.repo);
    let (text, color) = match repo {
        None => ("—".to_string(), muted()),
        Some(r) if !r.present => (
            r.missing.clone().unwrap_or_else(|| format!("私库不存在：{}", r.root)),
            t().p.danger,
        ),
        Some(r) => {
            let mut bits = vec![r.branch.clone().unwrap_or_else(|| "main".into())];
            if r.dirty == Some(true) {
                bits.push("未提交".into());
            }
            if let Some(ahead) = r.ahead.filter(|n| *n > 0) {
                bits.push(format!("未推送 {ahead}"));
            }
            if let Some(behind) = r.behind.filter(|n| *n > 0) {
                bits.push(format!("落后 {behind}"));
            }
            (bits.join(" · "), muted())
        }
    };
    let dirty_or_ahead = repo.is_some_and(|r| {
        r.dirty == Some(true) || r.ahead.is_some_and(|n| n > 0)
    });
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(8.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_size(t().fs(10.))
                .text_color(rgb(color))
                .child(text),
        )
        .when(dirty_or_ahead, |el| {
            el.child(
                div()
                    .id("el-push")
                    .flex_none()
                    .px(t().d(7.))
                    .py(t().d(3.))
                    .rounded(t().r(5.))
                    .text_size(t().fs(10.))
                    .text_color(rgb(t().p.accent_fg))
                    .bg(rgb(t().p.accent_soft))
                    .hover(|el| el.bg(rgb(t().p.accent_soft_hover)))
                    .child("推送")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.push_elements(cx))),
            )
        })
        .into_any_element()
}

/// 右栏：顶条（表单 / JSON + 动作） + 正文。
fn render_detail(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.elements_state;
    let Some(detail) = desk.element_detail() else {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w(t().d(0.))
            .bg(rgb(t().p.panel))
            .child(render_topbar(desk, false, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(t().d(40.))
                    .text_size(t().fs(12.5))
                    .text_color(rgb(muted()))
                    .child("左边选一条看详情。组是引用，包是原子 —— 一份 JSON 一个元素。"),
            )
            .into_any_element();
    };

    let body = match st.mode {
        Mode::Form => render_form(desk, &detail),
        Mode::Json => render_json(desk, cx),
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(render_topbar(desk, true, cx))
        .child(body)
        .into_any_element()
}

fn render_topbar(desk: &Desktop, has_selection: bool, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.elements_state;
    // 锁状态从盘上那份推出来（草稿永远没锁）。不在本地存一个「switch」——
    // 两份状态一定会分叉，而锁分叉的后果是“界面说开了、引擎说锁着”。
    let locked = !st.creating && st.selected_element().is_some_and(Element::locked);
    let mode_btn = |mode: Mode, cx: &mut Context<Desktop>| {
        let on = st.mode == mode;
        div()
            .id(ElementId::Name(format!("el-mode-{:?}", mode).into()))
            .px(t().d(9.))
            .py(t().d(5.))
            .rounded(t().r(6.))
            .text_size(t().fs(11.5))
            .text_color(rgb(if on { t().p.accent } else { muted() }))
            .when(on, |el| el.font_weight(FontWeight::SEMIBOLD))
            .hover(|el| el.bg(rgb(t().p.hover)))
            .child(mode.label())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.set_element_mode(mode, window, cx);
            }))
    };

    let mut bar = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .h(t().d(54.))
        .px(t().d(22.))
        .border_b(t().d(1.))
        .border_color(rgb(line_color()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(1.))
                .child(
                    div()
                        .text_size(t().fs(12.))
                        .text_color(rgb(text_color()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("元素库"),
                )
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(muted()))
                        .child("组与包 · 一份 JSON 一个元素"),
                ),
        )
        .child(div().flex_1());

    if has_selection {
        bar = bar
            .child(mode_btn(Mode::Form, cx))
            .child(mode_btn(Mode::Json, cx));
    }

    // 锁开关：盘上锁着的元素，保存 / 删除都变灰，只有这一个口子能解开。
    // （真拦住的是引擎：锁着时 PUT / DELETE 回 423，过界面也删不掉。）
    if has_selection && !st.creating {
        let locking = st.locking;
        bar = bar.child(
            div()
                .id("el-lock")
                .px(t().d(9.))
                .py(t().d(6.))
                .rounded(t().r(6.))
                .text_size(t().fs(11.5))
                .text_color(rgb(if locked { t().p.warn } else { muted() }))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .when(!locking, |el| {
                    el.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.toggle_lock(window, cx);
                    }))
                })
                .child(if locking {
                    "…".to_string()
                } else if locked {
                    "解锁".to_string()
                } else {
                    "锁定".to_string()
                }),
        );
    }

    // 手动刷新：**这一页唯一能重新读盘上的入口**。没有它，盘上那份被别人改过之后
    // 删除会一直 409（`base` 停在旧快照上），只能重启 App —— 2026-11-24 真机踩过。
    let fetching = st.loading;
    bar = bar.child(
        div()
            .id("el-refresh")
            .px(t().d(9.))
            .py(t().d(5.))
            .rounded(t().r(6.))
            .text_size(t().fs(11.5))
            .text_color(rgb(if fetching { t().p.disabled } else { muted() }))
            .when(!fetching, |el| {
                el.hover(|el| el.bg(rgb(t().p.hover)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.refresh_elements(cx);
                    }))
            })
            .child(if fetching { "刷新中…" } else { "刷新" }),
    );

    bar = bar.child(
        div()
            .id("el-new")
            .px(t().d(11.))
            .py(t().d(6.))
            .rounded(t().r(6.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.text_2))
            .hover(|el| el.bg(rgb(t().p.hover)))
            .child("新建")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.new_element(window, cx);
            })),
    );

    // 草稿还没落盘：没有东西可删，按钮不挂（不然点了是 404）。
    // **注意**：这一段只管「删除」，别顺手把下面的「保存」也圈进来 ——
    // 第一次写这里时把两个按钮放在同一个 `if` 里，于是草稿没有保存按钮，
    // 人只能看着一份填好的表单没法提交（真踩过）。
    if has_selection && !st.creating {
        let deletable = !locked && !st.saving;
        bar = bar.child(
            div()
                .id("el-delete")
                .px(t().d(9.))
                .py(t().d(6.))
                .rounded(t().r(6.))
                .text_size(t().fs(11.5))
                .text_color(rgb(if deletable { t().p.danger } else { t().p.disabled }))
                .when(deletable, |el| {
                    el.hover(|el| el.bg(rgb(t().p.danger_soft)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.elements_state.confirm_delete = true;
                            cx.notify();
                        }))
                })
                .child("删除"),
        );
    }

    // 保存：盘上的和草稿都有（草稿第一次保存是 POST）。锁着就是个死按钮 ——
    // 不挂点击，并在文案里说清楚为什么。
    if has_selection {
        let saving = st.saving || locked;
        let creating_now = st.creating;
        bar = bar.child(
            div()
                .id("el-save")
                .px(t().d(15.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(if saving { t().p.disabled } else { t().p.accent }))
                .text_size(t().fs(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(t().p.on_accent))
                .when(!saving, |el| {
                    el.hover(|el| el.bg(rgb(t().p.accent_hover)))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.save_element(window, cx);
                        }))
                })
                .child(match (saving, locked, creating_now) {
                    (_, true, _) => "已锁定",
                    (true, _, _) => "保存中…",
                    (false, false, true) => "建好并提交",
                    (false, false, false) => "保存并提交",
                }),
        );
    }

    bar.into_any_element()
}

/// 表单视图：kicker / 大标题 / 导语 / 路径行 / 细线 / 字段 / 细线 / 正文。
///
/// 字号层级就是层级本身（demo 01）：30px 细细的标题、15px 导语、10px 小标签 ——
/// 不靠框线和色块堆。
fn render_form(desk: &Desktop, detail: &Detail) -> AnyElement {
    let st = &desk.elements_state;
    let kind = detail.kind;
    let locked = detail.locked;
    let path = format!("{}/{}.json", kind.dir(), detail.id);
    let (fingerprint, fp_color) = match (detail.creating, detail.etag.as_deref()) {
        (true, _) => ("还没提交（草稿）".to_string(), t().p.warn),
        (false, Some(etag)) if !etag.is_empty() => {
            (format!("内容指纹 {}", short_hash(etag)), muted())
        }
        _ => ("读不出来".to_string(), t().p.danger),
    };

    let mut doc = div()
        .id("el-doc")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(t().d(0.))
        .overflow_y_scroll()
        .px(t().d(52.))
        .pt(t().d(38.))
        .pb(t().d(40.));

    doc = doc
        .child(
            div()
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.faint))
                .child(match kind {
                    ElementKind::Groups => "组 · GROUP",
                    ElementKind::Packages => "包 · PACKAGE",
                }),
        )
        .child(
            div()
                .mt(t().d(10.))
                .text_size(t().fs(30.))
                .font_weight(FontWeight::LIGHT)
                .text_color(rgb(if detail.broken { t().p.danger } else { text_color() }))
                .child(if detail.name.is_empty() {
                    "（还没名字）".to_string()
                } else {
                    detail.name.as_str().to_string()
                }),
        )
        .child(
            div()
                .mt(t().d(8.))
                .max_w(t().d(640.))
                .text_size(t().fs(15.))
                .line_height(t().d(26.))
                .text_color(rgb(t().p.text_2))
                .child(detail.desc.as_str().to_string()),
        )
        .child(
            div()
                .mt(t().d(12.))
                .flex()
                .gap(t().d(10.))
                .text_size(t().fs(10.5))
                .child(div().text_color(rgb(t().p.faint)).child(path))
                .child(div().text_color(rgb(fp_color)).child(fingerprint)),
        );

    if let Some(detail) = detail.detail.as_deref() {
        doc = doc.child(
            div()
                .mt(t().d(14.))
                .max_w(t().d(640.))
                .p(t().d(10.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.danger_fg))
                .child(detail.to_string()),
        );
    }

    // 锁着：字段全是灰的，上面一行说清楚去哪个口子解开。
    if detail.locked {
        doc = doc.child(
            div()
                .mt(t().d(14.))
                .max_w(t().d(640.))
                .flex()
                .items_center()
                .gap(t().d(8.))
                .p(t().d(10.))
                .rounded(t().r(7.))
                .bg(rgb(t().p.selected))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.text_2))
                .child(div().child("已锁定"))
                .child(
                    div()
                        .text_color(rgb(muted()))
                        .child("改不了也删不掉 —— 点顶栏「解锁」再改"),
                ),
        );
    }

    doc = doc.child(div().h(t().d(1.)).mt(t().d(30.)).mb(t().d(26.)).bg(rgb(line_color())));

    // 字段：ID 只读（它就是文件名，改名 = 新建 + 删旧的），别的都能改。
    doc = doc.child(field_label(if detail.creating {
        "ID · 等于文件名（只能小写字母、数字、连字符）"
    } else {
        "ID · 等于文件名"
    }));
    doc = if detail.creating {
        doc.child(
            div()
                .mt(t().d(6.))
                .max_w(t().d(420.))
                .child(Input::new(&st.form_id).small()),
        )
    } else {
        doc.child(
            div()
                .mt(t().d(5.))
                .text_size(t().fs(12.))
                .font_family(mono())
                .text_color(rgb(t().p.text_2))
                .child(detail.id.clone()),
        )
    };

    doc = doc.child(div().mt(t().d(22.)).child(field_label("NAME")));
    doc = doc.child(div().mt(t().d(6.)).max_w(t().d(620.)).child(Input::new(&st.form_name).small().disabled(locked)));

    doc = doc.child(div().mt(t().d(22.)).child(field_label("DESC")));
    doc = doc.child(div().mt(t().d(6.)).max_w(t().d(620.)).child(Input::new(&st.form_desc).small().disabled(locked)));

    match kind {
        ElementKind::Groups => {
            doc = doc.child(
                div()
                    .mt(t().d(22.))
                    .child(field_label("PACKAGES · 引用的包 id，逗号分隔")),
            );
            doc = doc.child(
                div()
                    .mt(t().d(6.))
                    .max_w(t().d(620.))
                    .child(Input::new(&st.form_refs).small().disabled(locked)),
            );
            // 断链点名（只显示引擎算出来的，不自己比对）。
            if let Some(data) = st.data.as_ref() {
                let missing = data.resolved.missing_in(&detail.id);
                if !missing.is_empty() {
                    doc = doc.child(
                        div()
                            .mt(t().d(10.))
                            .flex()
                            .flex_wrap()
                            .gap(t().d(12.))
                            .text_size(t().fs(11.5))
                            .text_color(rgb(t().p.danger))
                            .children(missing.into_iter().map(|id| {
                                div()
                                    .child(format!("{id}（断链：packages/{id}.json 不存在）"))
                                    .into_any_element()
                            })),
                    );
                }
            }
        }
        ElementKind::Packages => {
            // 凭证包（Nous#33）：另一套字段 —— HOST / 凭证类型 / VALUE（只写）/ SCOPE，
            // 没有 BODY（凭证没有正文），多一块「引用它的」订阅源清单。
            let is_credential = detail.credential;
            if is_credential {
                doc = doc.child(div().mt(t().d(22.)).child(field_label("HOST · 域（组名即域）")));
                doc = doc.child(
                    div()
                        .mt(t().d(6.))
                        .max_w(t().d(620.))
                        .child(Input::new(&st.form_host).small().disabled(locked)),
                );
                doc = doc.child(
                    div()
                        .mt(t().d(22.))
                        .child(field_label("KIND · 凭证类型")),
                );
                doc = doc.child(
                    div()
                        .mt(t().d(6.))
                        .max_w(t().d(620.))
                        .child(Input::new(&st.form_ckind).small().disabled(locked)),
                );
                // VALUE 只写：新建可输（真值，只发这一次），保存后永远显示「已保存 · 值在内核」。
                // **没有「查看」按钮** —— 引擎不回值，做不出；想换值就重贴（JSON 里改 value 同理）。
                doc = doc.child(div().mt(t().d(22.)).child(field_label(if detail.creating {
                    "VALUE · 只写不读；保存时引擎会试探一次（5s）"
                } else {
                    "VALUE · 只写不读（换值就重贴一份）"
                })));
                let saved = !detail.creating
                    && desk
                        .elements_state
                        .data
                        .as_ref()
                        .and_then(|d| d.find(ElementKind::Packages, &detail.id))
                        .map(|e| e.credential().is_some_and(|c| c.is_ready()))
                        .unwrap_or(true);
                if detail.creating {
                    doc = doc.child(
                        div()
                            .mt(t().d(6.))
                            .max_w(t().d(620.))
                            .h(t().d(76.))
                            .child(
                                Textarea::new(&st.form_value)
                                    .size_full()
                                    .font_family(mono())
                                    .disabled(locked),
                            ),
                    );
                } else {
                    doc = doc.child(
                        div()
                            .mt(t().d(6.))
                            .max_w(t().d(620.))
                            .p(t().d(10.))
                            .rounded(t().r(7.))
                            .bg(rgb(t().p.selected))
                            .text_size(t().fs(11.5))
                            .text_color(rgb(if saved {
                                t().p.text_2
                            } else {
                                t().p.warn
                            }))
                            .child(if saved {
                                "已保存 · 值在内核 data/credentials.json（0600），这页看不到也不会回传".to_string()
                            } else {
                                "还没存过值（引擎说 missing）—— 重贴一份再保存".to_string()
                            }),
                    );
                }
                doc = doc.child(div().mt(t().d(22.)).child(field_label("SCOPE · 作用域")));
                doc = doc.child(
                    div()
                        .mt(t().d(6.))
                        .max_w(t().d(620.))
                        .child(Input::new(&st.form_scope).small().disabled(locked)),
                );
                doc = doc.child(div().mt(t().d(22.)).child(field_label("TAGS · 逗号分隔")));
                doc = doc.child(
                    div()
                        .mt(t().d(6.))
                        .max_w(t().d(620.))
                        .child(Input::new(&st.form_tags).small().disabled(locked)),
                );
                // 引用它的订阅源：**引擎回包给什么画什么**（sources.json 里 `credential`
                // 那一格），客户端不自己数 —— 两份真相必然分叉。
                if let Some(refs) = &detail.credential_refs {
                    doc = doc.child(
                        div()
                            .mt(t().d(22.))
                            .child(field_label(&format!("引用它的（{}）", refs.len()))),
                    );
                    if refs.is_empty() {
                        doc = doc.child(
                            div()
                                .mt(t().d(6.))
                                .text_size(t().fs(12.))
                                .text_color(rgb(muted()))
                                .child("还没有订阅源用这颗包"),
                        );
                    } else {
                        doc = doc.child(
                            div()
                                .mt(t().d(6.))
                                .flex()
                                .flex_col()
                                .gap(t().d(4.))
                                .children(refs.iter().map(|name| {
                                    div()
                                        .text_size(t().fs(12.))
                                        .text_color(rgb(t().p.text_2))
                                        .child(format!("订阅源 {name}"))
                                        .into_any_element()
                                })),
                        );
                    }
                }
            } else {
                doc = doc.child(
                    div()
                        .mt(t().d(22.))
                        .child(field_label("正文 · BODY")),
                );
                doc = doc.child(
                    div()
                        .mt(t().d(6.))
                        .max_w(t().d(680.))
                        .h(t().d(160.))
                        .child(
                            Textarea::new(&st.form_body)
                                .size_full()
                                .font_family(mono())
                                .disabled(locked),
                        ),
                );
                doc = doc.child(div().mt(t().d(22.)).child(field_label("TAGS · 逗号分隔")));
                doc = doc.child(
                    div()
                        .mt(t().d(6.))
                        .max_w(t().d(620.))
                        .child(Input::new(&st.form_tags).small().disabled(locked)),
                );
                // 属于哪些组：引用是「组 → 包」单向的，这里只是把它反过来画一眼。
                if let Some(data) = st.data.as_ref() {
                    let owners: Vec<String> = data
                        .groups
                        .iter()
                        .filter(|g| g.packages().iter().any(|p| *p == detail.id))
                        .map(|g| g.name().to_string())
                        .collect();
                    doc = doc.child(div().mt(t().d(22.)).child(field_label("属于")));
                    doc = doc.child(
                        div()
                            .mt(t().d(6.))
                            .text_size(t().fs(12.))
                            .text_color(rgb(if owners.is_empty() { muted() } else { t().p.text_2 }))
                            .child(if owners.is_empty() {
                                "未归组".to_string()
                            } else {
                                owners.join(" · ")
                            }),
                    );
                }
            }
        }
    }

    doc.into_any_element()
}

fn field_label(text: &str) -> AnyElement {
    div()
        .text_size(t().fs(9.5))
        .text_color(rgb(t().p.faint))
        .child(text.to_string())
        .into_any_element()
}

/// 内容指纹太长，头 8 位够认人。
fn short_hash(etag: &str) -> String {
    etag.chars().take(8).collect()
}

/// JSON 视图：原文可改 + 底部一行本地校验。
///
/// 用 `Textarea` 而不是只读高亮：这一栏**是**写入口（demo 01 的 B 模式），
/// 只读的话「改一个未知字段」就只能去命令行。高亮交给语法着色那一栏（`render_json_preview`
/// 没有——这里就用等宽 + 主题色，选中复制靠 `Textarea` 自己的选区）。
fn render_json(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.elements_state;
    let locked = st.detail().is_some_and(|d| d.locked);
    let err = st.json_error.clone();
    let lines = st
        .json
        .read(cx)
        .value()
        .lines()
        .count()
        .max(1);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(t().d(0.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .px(t().d(28.))
                .pt(t().d(20.))
                .pb(t().d(10.))
                .text_size(t().fs(10.))
                .text_color(rgb(t().p.faint))
                .child("JSON · 与表单是同一份")
                .child(div().flex_1())
                .child(format!("{lines} 行")),
        )
        .child(
            div()
                .id("el-json")
                .flex_1()
                .min_h(t().d(0.))
                .mx(t().d(22.))
                .mb(t().d(10.))
                .child(
                    Textarea::new(&st.json)
                        .size_full()
                        .font_family(mono())
                        .disabled(locked),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(14.))
                .px(t().d(28.))
                .py(t().d(9.))
                .border_t(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(10.5))
                .child(match err {
                    Some(e) => div().text_color(rgb(t().p.danger)).child(e),
                    None => div().text_color(rgb(t().p.ok)).child("JSON 能解析"),
                })
                .child(div().flex_1())
                .child(div().text_color(rgb(if locked { t().p.warn } else { muted() })).child(
                    if locked {
                        "已锁定 · 先解锁才能存"
                    } else {
                        "保存会提交一条 · push 尽力而为"
                    },
                ))
                // 凭证包的一句提示（Nous#33）：value 那格回读永远是 ***，
                // 在 JSON 里改它照常提交（写入收真值）—— 提示一句就够，不加新机制。
                .when(
                    desk.element_detail().is_some_and(|d| d.credential),
                    |el| {
                        el.child(
                            div()
                                .text_size(t().fs(10.5))
                                .text_color(rgb(t().p.warn))
                                .child("value 只写：回读永远 ***，改它就重贴一份真值"),
                        )
                    },
                ),
        )
        .into_any_element()
}

/// 删除的二次确认。盖在整页上，**不给**「回车就删」—— 不可逆的动作要多走一步。
fn render_delete_confirm(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let (kind, id) = desk
        .elements_state
        .selected
        .as_ref()
        .cloned()
        .unwrap_or((ElementKind::Groups, String::new()));
    // Nous#33：删凭证包时多列一段「被谁引用」—— 这些源下次 refresh 会 401
    //（镜像和技能不动）。**引擎回包给才列**（老引擎没有这段时一句话也不多说，
    // 不是「没人用」）。
    let cred_refs = if kind == ElementKind::Packages
        && desk
            .elements_state
            .data
            .as_ref()
            .and_then(|d| d.find(ElementKind::Packages, &id))
            .is_some_and(nous_engine::Element::is_credential)
    {
        desk.upstream
            .sources
            .as_ref()
            .map(|list| {
                list.iter()
                    .filter(|s| s.credential.as_deref() == Some(id.as_str()))
                    .map(|s| s.name.clone())
                    .collect::<Vec<_>>()
            })
    } else {
        None
    };
    let cred_block = cred_refs.map(|refs| {
        div()
            .flex()
            .flex_col()
            .gap(t().d(4.))
            .p(t().d(10.))
            .rounded(t().r(7.))
            .bg(rgb(t().p.warn_soft))
            .text_size(t().fs(11.))
            .text_color(rgb(t().p.text_2))
            .child(
                div()
                    .text_color(rgb(t().p.warn))
                    .child(if refs.is_empty() {
                        "没有订阅源引用这颗包".to_string()
                    } else {
                        format!("{} 个订阅源在用它", refs.len())
                    }),
            )
            .when(!refs.is_empty(), |el| {
                el.child(
                    div()
                        .line_height(t().d(16.))
                        .child(refs.iter().map(|n| format!("{n} 失去凭证 → 下次 refresh 401")).collect::<Vec<_>>().join("\n")),
                )
                .child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(muted()))
                        .child("镜像和已导入的技能不动 —— 只是拉不动新的"),
                )
            })
    });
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
                .w(t().d(360.))
                .flex()
                .flex_col()
                .gap(t().d(12.))
                .p(t().d(20.))
                .rounded(t().r(10.))
                .bg(rgb(t().p.overlay))
                .shadow_lg()
                .child(
                    div()
                        .text_size(t().fs(13.))
                        .text_color(rgb(text_color()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("删掉 {id}？")),
                )
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .line_height(t().d(18.))
                        .text_color(rgb(muted()))
                        .child("文件会从私库里删掉，并且提交一条。历史还在 git 里，但这页上看不到了。"),
                )
                .when_some(cred_block, |el, block| el.child(block))
                .child(
                    div()
                        .flex()
                        .gap(t().d(8.))
                        .justify_end()
                        .child(
                            div()
                                .id("el-del-cancel")
                                .px(t().d(12.))
                                .py(t().d(7.))
                                .rounded(t().r(6.))
                                .border(t().d(1.))
                                .border_color(rgb(t().p.line))
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.text_2))
                                .child("留下")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.elements_state.confirm_delete = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("el-del-ok")
                                .px(t().d(12.))
                                .py(t().d(7.))
                                .rounded(t().r(6.))
                                .bg(rgb(t().p.danger))
                                .text_size(t().fs(11.5))
                                .text_color(rgb(t().p.on_accent))
                                .child("删掉并提交")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.delete_element(cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}
