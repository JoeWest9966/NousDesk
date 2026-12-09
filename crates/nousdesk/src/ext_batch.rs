//! 扩展批量操作（Desk#68）：选择模式 + 底部条 + 半失败逐条点名。
//!
//! **零新端点。** 引擎只有单条端点（`POST /v1/repos/extend/{archive,restore}`、
//! `POST /v1/extensions/category`、`POST /v1/extensions/install`），所谓「批量」
//! 就是客户端并发 N 次再汇总（`EngineClient::repo_op_many` / `ext_category_many` /
//! `ext_install_many`，三条共用 `client::run_many`）。
//! 所以 `CLIENT_PATHS` / `dead_paths.rs::ENGINE_ROUTES` / `routes.json` 一行都不加。
//!
//! 这个模块只装**批量的状态与渲染**，`resources.rs` 那边只留接线（状态字段 +
//! 列表分支入口）—— #67 / #70 也在改那个文件，能少碰一行就少一行冲突。
//!
//! ## 票面钉死的几条
//!
//! - **浏览态零污染**：不进选择模式，勾选框 / 全选栏 / 底部条一个节点都不渲染。
//! - **核心扩展永久禁用**：`nous` / `skills` / `prompts` 勾不上，误点给 toast；
//!   不等引擎回 403（那是网络往返换一句已知的拒绝）。
//! - **半失败逐条点名**：403 / 409 的引擎原文一行一条，绝不合一句「部分失败」。
//! - **归档 ≠ 删除**：purge 不在批量条里。
//! - **不做部分回滚**：单条端点自身幂等，用户对没变的那几条重跑即可。

use std::collections::{BTreeSet, HashMap};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::EngineError;

use crate::app::{Desktop, NoticeKind};
use crate::resources::ExtKind;
use crate::resource_write::{Confirm, ConfirmAct, Kind};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

/// 核心三条：引擎侧卸载 403，这里连勾都不让勾。
pub(crate) const CORE: [&str; 3] = ["nous", "skills", "prompts"];

/// 底部条高度（票面 / demo 钉死 52）。
pub(crate) const BOTTOM_BAR_H: f32 = 52.;

/// 这一行能不能被批量勾上。
///
/// 核心三条按**名字**判（引擎的 `core` 字段只在 `items[]` 里有，老形状没有）；
/// 内置 / 待重写 / 变体三档不走仓级归档（`extend/.archive/` 里没有它们的位置），
/// 给了勾选框只会换来一次 404。**加载失败的反而是可勾的** —— 把一条坏扩展先归档出去
/// 正是常见动作，成不成由引擎说（403 原文会进结果面板）。
pub(crate) fn row_selectable(name: &str, kind: ExtKind) -> bool {
    if CORE.contains(&name) {
        return false;
    }
    !matches!(kind, ExtKind::Builtin | ExtKind::Legacy | ExtKind::Variant)
}

/// 选择模式里这一行画不画勾选框。核心三条**画一个禁用的框**（看得见为什么勾不上）；
/// 浏览态一个都不画。
pub(crate) fn shows_checkbox(st: &BatchState, name: &str, kind: ExtKind) -> bool {
    st.mode && (row_selectable(name, kind) || CORE.contains(&name))
}

/// 全选三态。跨「核心禁用行」计算：它们既不让「全」成立，也不让「部分」凭空出现。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tri {
    /// 一条都没勾。
    None,
    /// 勾了一部分。
    Some,
    /// 可勾的行全勾上了。
    All,
}

pub(crate) fn tri_state(selectable: &BTreeSet<String>, sel: &BTreeSet<String>) -> Tri {
    let picked = selectable.iter().filter(|n| sel.contains(*n)).count();
    if picked == 0 {
        Tri::None
    } else if picked == selectable.len() {
        Tri::All
    } else {
        Tri::Some
    }
}

/// 勾 / 取消一条的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Toggle {
    Added,
    Removed,
    /// 核心扩展 / 不可勾的行：不改状态，UI 给一句 toast。
    Blocked,
}

/// 一次批量干的是哪件事（只影响文案，不影响打哪个端点）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum BatchOpLabel {
    #[default]
    Archive,
    Category(String),
    Restore,
}

impl BatchOpLabel {
    pub(crate) fn title(&self) -> String {
        match self {
            Self::Archive => "归档完成".into(),
            Self::Category(cat) => format!("换类别完成（{cat}）"),
            Self::Restore => "恢复完成".into(),
        }
    }

    /// 一次动作结束时的那句 toast（票面钉的文案，照 demo `ext-batch`）。
    ///
    /// 换类别那句要点名「几项原本就是、跳过了」—— 否则用户会以为全都改了
    /// （结果面板里那几条 `–` 才是逐条点名，toast 只作摘要）。
    pub(crate) fn toast(&self, r: &BatchResult) -> String {
        match self {
            Self::Category(cat) => {
                if r.unchanged.is_empty() {
                    format!("已把 {} 项改为「{cat}」", r.ok.len())
                } else {
                    format!(
                        "已把 {} 项改为「{cat}」 · {} 项原本就是，跳过",
                        r.ok.len(),
                        r.unchanged.len()
                    )
                }
            }
            other => format!("{} · {}", other.title(), summary_line(r)),
        }
    }
}

/// 一次批量的结果。`ok` 成功；`unchanged` 是「没变」——引擎拒绝的（403 / 409 原文）
/// 与按设计跳过的（已是目标类别）都进这里，逐条一行。
#[derive(Debug, Clone, Default)]
pub(crate) struct BatchResult {
    pub(crate) op: BatchOpLabel,
    pub(crate) ok: Vec<String>,
    pub(crate) unchanged: Vec<(String, String)>,
}

/// 结果面板标题：「N 成功 · M 未变 · 共 K 项」。**不合一句「部分失败」**。
pub(crate) fn summary_line(r: &BatchResult) -> String {
    format!(
        "{} 成功 · {} 未变 · 共 {} 项",
        r.ok.len(),
        r.unchanged.len(),
        r.ok.len() + r.unchanged.len()
    )
}

/// 「已是目标类别，跳过」那句。跳过与失败在结果面板里标记不同（`–` / `✕`），但都逐条留着。
pub(crate) fn skipped_line(category: &str) -> String {
    format!("已是「{category}」，跳过（没重复写）")
}

/// 结果面板的逐行内容：`(标记, 名字, 原文 / 原因)`。成功没有第二句。
pub(crate) fn result_rows(r: &BatchResult) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for name in &r.ok {
        out.push(("✓".to_string(), name.clone(), String::new()));
    }
    for (name, why) in &r.unchanged {
        let mark = if why.starts_with("已是") { "–" } else { "✕" };
        out.push((mark.to_string(), name.clone(), why.clone()));
    }
    out
}

/// 勾 0 条点动作：只给一句话，一个请求都不发。
pub(crate) fn empty_guard(n: usize) -> Option<&'static str> {
    (n == 0).then_some("先勾几条")
}

/// 换类别的执行计划：`(要写的, 已是目标类别要跳过的)`，顺序跟选择一致。
///
/// 跳过是因为「写一遍同样的值」只会换来一条空提交 —— 引擎不判，客户端判。
pub(crate) fn plan_category<'a>(
    rows: &'a [(String, Option<String>)],
    target: &str,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut apply = Vec::new();
    let mut skip = Vec::new();
    for (name, category) in rows {
        if category.as_deref() == Some(target) {
            skip.push(name.as_str());
        } else {
            apply.push(name.as_str());
        }
    }
    (apply, skip)
}

/// 换类别弹层（420）的状态：选了哪个类别。
#[derive(Debug, Clone, Default)]
pub(crate) struct CategoryPicker {
    pub(crate) pick: Option<String>,
}

/// 批量的全部状态。只挂在 `ResourceState` 上，不往 `Desktop` 别处塞。
#[derive(Debug, Default)]
pub(crate) struct BatchState {
    /// 选择模式。false = 浏览态，勾选框 / 全选栏 / 底部条一个节点都不画。
    pub(crate) mode: bool,
    pub(crate) sel: BTreeSet<String>,
    /// 上一次批量的结果面板。`Some` 时压在选择模式上面。
    pub(crate) result: Option<BatchResult>,
    pub(crate) picker: Option<CategoryPicker>,
    /// 每条被几处引用（`GET /v1/extensions/refs` 的条数）。`None` = 404 / 没查到 = 不知道。
    pub(crate) refs: HashMap<String, Option<usize>>,
    pub(crate) busy: bool,
}

impl BatchState {
    pub(crate) fn enter(&mut self) {
        self.mode = true;
    }

    /// 退回浏览态：清选择、收弹层，**不动数据**（票面：Esc / 退出不动数据）。
    pub(crate) fn exit(&mut self) {
        self.mode = false;
        self.sel.clear();
        self.picker = None;
        self.refs.clear();
    }

    pub(crate) fn toggle(&mut self, name: &str, selectable: bool) -> Toggle {
        if !selectable {
            return Toggle::Blocked;
        }
        if self.sel.remove(name) {
            Toggle::Removed
        } else {
            self.sel.insert(name.to_string());
            Toggle::Added
        }
    }

    /// 全选 / 全清（那颗框是开关）：已经全勾上了就清空。
    pub(crate) fn select_all(&mut self, selectable: &BTreeSet<String>) {
        if tri_state(selectable, &self.sel) == Tri::All {
            self.sel.clear();
            return;
        }
        for name in selectable {
            self.sel.insert(name.clone());
        }
    }

    pub(crate) fn selected_names(&self) -> Vec<String> {
        self.sel.iter().cloned().collect()
    }

    pub(crate) fn is_selected(&self, name: &str) -> bool {
        self.sel.contains(name)
    }

    pub(crate) fn set_refs(&mut self, name: &str, n: usize) {
        self.refs.insert(name.to_string(), Some(n));
    }

    /// 404 / 没查到：记成「不知道」，不记成 0 —— 「没人用」和「不知道」不是一回事。
    pub(crate) fn set_refs_unknown(&mut self, name: &str) {
        self.refs.insert(name.to_string(), None);
    }

    pub(crate) fn refs_known(&self, name: &str) -> bool {
        matches!(self.refs.get(name), Some(Some(_)))
    }

    pub(crate) fn refs_of(&self, name: &str) -> Option<usize> {
        self.refs.get(name).copied().flatten()
    }

    pub(crate) fn refs_total(&self) -> usize {
        self.sel.iter().filter_map(|n| self.refs_of(n)).sum()
    }

    pub(crate) fn refs_names(&self) -> Vec<String> {
        self.sel
            .iter()
            .filter(|n| self.refs_of(n).is_some_and(|c| c > 0))
            .cloned()
            .collect()
    }
}

// ── 执行 ───────────────────────────────────────────────────────────────

/// 引擎错误 → 结果面板那一行：`409 · 原文`。原文一字不改，只前置状态码。
///
/// 网络层的错（连不上 / 超时）也照这条走：`— · 网络：…`。宁可难看，也不吞掉。
pub(crate) fn failure_line(e: &EngineError) -> String {
    match e {
        EngineError::Engine { status, message, .. } => format!("{status} · {message}"),
        other => format!("— · {other}"),
    }
}

/// 底部条上能点的三件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchAsk {
    Category,
    Archive,
    Restore,
}

/// 幂等锚里的那一段。一次动作一个，重放要人自己再点一次。
pub(crate) fn new_anchor() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{ms}")
}

impl Desktop {
    /// 进 / 出选择模式。「选择」按钮与 Esc 共用这一处。
    pub(crate) fn ext_batch_toggle_mode(&mut self, cx: &mut Context<Self>) {
        if self.resources.batch.mode {
            self.resources.batch.exit();
        } else {
            self.resources.batch.enter();
            // 进选择模式先把详情选中清掉：一行同时「选中」又「勾着」是两套高亮。
            self.resources.selected = None;
        }
        cx.notify();
    }

    pub(crate) fn ext_batch_exit(&mut self, cx: &mut Context<Self>) {
        self.resources.batch.exit();
        cx.notify();
    }

    /// 点行首 / 选择模式下点整行 = 勾选（双击进详情只在浏览态成立）。
    pub(crate) fn ext_batch_toggle_row(
        &mut self,
        name: String,
        kind: ExtKind,
        cx: &mut Context<Self>,
    ) {
        let selectable = row_selectable(&name, kind);
        match self.resources.batch.toggle(&name, selectable) {
            Toggle::Blocked => self.notify("核心扩展不能批量操作", NoticeKind::Info, cx),
            Toggle::Added | Toggle::Removed => cx.notify(),
        }
    }

    /// 表头那颗全选框。`selectable` 由列表按当前筛选算好（只对可勾行生效）。
    pub(crate) fn ext_batch_select_all(
        &mut self,
        selectable: BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        self.resources.batch.select_all(&selectable);
        cx.notify();
    }

    /// 底部条上的动作：勾 0 条只 toast，一个请求都不打。
    pub(crate) fn ext_batch_ask(&mut self, act: BatchAsk, cx: &mut Context<Self>) {
        if let Some(msg) = empty_guard(self.resources.batch.sel.len()) {
            self.notify(msg, NoticeKind::Info, cx);
            return;
        }
        match act {
            BatchAsk::Category => {
                self.resources.batch.picker = Some(CategoryPicker::default());
                cx.notify();
            }
            BatchAsk::Archive | BatchAsk::Restore => {
                self.ext_batch_prefetch_refs(cx);
                let n = self.resources.batch.sel.len();
                self.resources.confirm = Some(Confirm {
                    kind: Kind::Ext,
                    name: String::new(),
                    entry: None,
                    act: match act {
                        BatchAsk::Archive => ConfirmAct::BatchArchive,
                        _ => ConfirmAct::BatchRestore,
                    },
                    busy: false,
                    err: None,
                    batch_count: n,
                });
                cx.notify();
            }
        }
    }

    /// 换类别：选完类别再走确认层（`ConfirmAct::BatchCategory`）。
    pub(crate) fn ext_batch_pick_category(&mut self, cat: String, cx: &mut Context<Self>) {
        self.resources.batch.picker = None;
        let n = self.resources.batch.sel.len();
        self.resources.confirm = Some(Confirm {
            kind: Kind::Ext,
            name: cat,
            entry: None,
            act: ConfirmAct::BatchCategory,
            busy: false,
            err: None,
            batch_count: n,
        });
        cx.notify();
    }

    /// 归档 / 恢复确认层打开时，对每条查一次引用（`GET /v1/extensions/refs`）。
    ///
    /// 批量形参 `names=` 还没进内核（Nous#110 只落了单条），所以这里并发 N 次单条查询 ——
    /// 只读、便宜；404 记成「不知道」（不画红、不计数）。
    fn ext_batch_prefetch_refs(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else { return };
        let names = self.resources.batch.selected_names();
        self.resources.batch.refs.clear();
        cx.spawn(async move |this, cx| {
            let jobs = names.into_iter().map(|name| {
                let engine = engine.clone();
                async move {
                    let n = engine.refs(&name).await.map(|r| r.refs.len());
                    (name, n)
                }
            });
            let got = futures_util::future::join_all(jobs).await;
            let _ = this.update(cx, |this, cx| {
                for (name, n) in got {
                    match n {
                        Ok(n) => this.resources.batch.set_refs(&name, n),
                        Err(_) => this.resources.batch.set_refs_unknown(&name),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 结果面板「知道了」：关面板、退出选择模式、重拉列表。
    pub(crate) fn ext_batch_ack(&mut self, cx: &mut Context<Self>) {
        // 结果面板的出口只有这一处：Esc 与「知道了」都调它，别在 app.rs 里直接 `take()`
        // （评审 B5：绕过状态机改别人的私有字段）。
        let Some(r) = self.resources.batch.result.take() else { return };
        let summary = r.op.toast(&r);
        self.resources.batch.exit();
        self.load_resources(true, cx);
        self.notify(summary, NoticeKind::Info, cx);
    }

    /// 换类别弹层的出口：Esc 与「取消」都走它。
    pub(crate) fn ext_batch_close_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if self.resources.batch.picker.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    /// 确认之后真正执行。**逐条并发 + 逐条收结果**，失败不回滚已成功的那些。
    pub(crate) fn ext_batch_run(
        &mut self,
        act: ConfirmAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if act == ConfirmAct::BatchCategory {
            let cat = self
                .resources
                .confirm
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_default();
            self.ext_batch_run_category(cat, window, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        // 能力闸：批量打的是既有单条端点，所以问的就是那一条的真路径。
        let gate_path = match act {
            ConfirmAct::BatchRestore => "/v1/extensions/install",
            _ => "/v1/repos/extend/archive",
        };
        if let Some(reason) = self.resource_write_gate("POST", gate_path) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let names = self.resources.batch.selected_names();
        if let Some(msg) = empty_guard(names.len()) {
            self.notify(msg, NoticeKind::Info, cx);
            return;
        }
        if let Some(c) = self.resources.confirm.as_mut() {
            c.busy = true;
            c.err = None;
        }
        self.resources.batch.busy = true;
        cx.notify();

        // 幂等锚：一次动作一个，每条再拼上自己的名字（重放不会互相顶掉）。
        let anchor = format!("desk-batch-{}", new_anchor());
        let restore = act == ConfirmAct::BatchRestore;
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let reload_engine = engine.clone();
            let (results, reloaded) = handle
                .spawn(async move {
                    // 三条批量走协议层同一条路（`run_many` 在 client.rs 里）：归档 / 恢复
                    // 都是「一个名字一次单条端点、每条一个锚」。以前恢复那条自拼
                    // `{"name"}` 直发、不带锚，跟归档分叉成两种口径（评审 B2）。
                    let results = if restore {
                        engine.ext_install_many(&names, &anchor).await
                    } else {
                        engine.repo_op_many("extend", "archive", &names, &anchor).await
                    };
                    // 装回垃圾站要引擎自己重装注册表，否则「页面说装着、会话里没有」。
                    let reloaded = if restore && results.iter().any(|(_, r)| r.is_ok()) {
                        Some(reload_engine.ext_reload().await.is_ok())
                    } else {
                        None
                    };
                    (results, reloaded)
                })
                .await
                .unwrap_or_default();

            let _ = this.update_in(cx, |this, window, cx| {
                let mut result = BatchResult {
                    op: if restore {
                        BatchOpLabel::Restore
                    } else {
                        BatchOpLabel::Archive
                    },
                    ..Default::default()
                };
                for (name, res) in results {
                    match res {
                        Ok(_) => result.ok.push(name),
                        Err(e) => result.unchanged.push((name, failure_line(&e))),
                    }
                }
                this.resources.confirm = None;
                this.resources.batch.busy = false;
                this.resources.batch.result = Some(result);
                if matches!(reloaded, Some(false)) {
                    this.notify(
                        "装回来了，但注册表没重装成功 —— 清单可能还是旧的",
                        NoticeKind::Error,
                        cx,
                    );
                }
                // Desk-A9 判据 4：恢复 = 注册表发布，重探 capabilities 让入口开关同步。
                this.refresh_capabilities(cx);
                cx.notify();
                let _ = window;
            });
        })
        .detach();
    }

    /// 换类别：跳过「已经是目标类别」的那些，只对剩下的发请求。
    ///
    /// 跳过的那几条也进结果面板（`–` + 原因）—— 「3 项里有 1 项没动」必须说出来，
    /// 否则用户会以为全改了。
    pub(crate) fn ext_batch_run_category(
        &mut self,
        category: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        if let Some(reason) = self.resource_write_gate("POST", "/v1/extensions/category") {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let rows = self.ext_batch_selected_rows();
        if let Some(msg) = empty_guard(rows.len()) {
            self.notify(msg, NoticeKind::Info, cx);
            return;
        }
        let (apply, skip) = plan_category(&rows, &category);
        let skipped: Vec<(String, String)> = skip
            .iter()
            .map(|n| (n.to_string(), skipped_line(&category)))
            .collect();
        if apply.is_empty() {
            // 全都要跳过：一条请求都不打，直接说结论。
            self.resources.confirm = None;
            self.resources.batch.result = Some(BatchResult {
                op: BatchOpLabel::Category(category),
                ok: Vec::new(),
                unchanged: skipped,
            });
            cx.notify();
            return;
        }
        let names: Vec<String> = apply.iter().map(|n| n.to_string()).collect();
        if let Some(c) = self.resources.confirm.as_mut() {
            c.busy = true;
            c.err = None;
        }
        self.resources.batch.busy = true;
        cx.notify();

        let anchor = format!("desk-batch-cat-{}", new_anchor());
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let cat = category.clone();
            let results = handle
                .spawn(async move {
                    engine
                        .ext_category_many(&names, Some(cat.as_str()), &anchor)
                        .await
                })
                .await
                .unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                let mut result = BatchResult {
                    op: BatchOpLabel::Category(category.clone()),
                    ok: Vec::new(),
                    unchanged: skipped,
                };
                for (name, res) in results {
                    match res {
                        Ok(_) => result.ok.push(name),
                        Err(e) => result.unchanged.push((name, failure_line(&e))),
                    }
                }
                this.resources.confirm = None;
                this.resources.batch.busy = false;
                this.resources.batch.result = Some(result);
                cx.notify();
                let _ = window;
            });
        })
        .detach();
    }

    /// 选中那些行的 `(名字, 当前类别)`。类别只在扩展面上有意义，其它段给 `None`。
    pub(crate) fn ext_batch_selected_rows(&self) -> Vec<(String, Option<String>)> {
        let r = &self.resources;
        let Some(view) = r.ext_view() else {
            return r.batch.selected_names().into_iter().map(|n| (n, None)).collect();
        };
        r.batch
            .selected_names()
            .into_iter()
            .map(|name| {
                let cat = view
                    .exts
                    .items
                    .iter()
                    .find(|i| i.name == name)
                    .and_then(|i| i.category.clone())
                    .or_else(|| {
                        view.exts
                            .catalog
                            .iter()
                            .find(|e| e.name == name)
                            .and_then(|e| e.category.first().cloned())
                    });
                (name, cat)
            })
            .collect()
    }
}

// ── 渲染 ───────────────────────────────────────────────────────────────

fn text_color() -> u32 {
    t().p.text
}
fn muted() -> u32 {
    t().p.muted
}

/// 列表头那颗「选择 / 退出选择」。
pub(crate) fn select_button(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let on = desk.resources.batch.mode;
    div()
        .id("res-batch-select")
        .flex()
        .items_center()
        .h(t().d(22.))
        .px(t().d(8.))
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgb(if on { t().p.accent } else { t().p.line }))
        .bg(rgb(if on { t().p.accent_soft } else { t().p.panel }))
        .text_size(t().fs(11.))
        .text_color(rgb(if on { t().p.accent_fg } else { t().p.text_2 }))
        .hover(|el| el.bg(rgb(t().p.hover)))
        .child(if on { "退出选择" } else { "选择" })
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.ext_batch_toggle_mode(cx);
        }))
        .into_any_element()
}

/// 选择栏：全选三态 + 右侧「已选 N 项」。只在选择模式里出现。
pub(crate) fn select_bar(
    desk: &Desktop,
    selectable: BTreeSet<String>,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let tri = tri_state(&selectable, &desk.resources.batch.sel);
    let n = desk.resources.batch.sel.len();
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(6.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .id("res-batch-all")
                .flex()
                .items_center()
                .gap(t().d(6.))
                .cursor_pointer()
                .child(box_mark(tri, false))
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(t().p.text_2))
                        .child("全选"),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.ext_batch_select_all(selectable.clone(), cx);
                })),
        )
        .child(div().flex_1())
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child(format!("已选 {n} 项")),
        )
        .into_any_element()
}

/// 13px 方框：`All` 打勾、`Some` 一横、`None` 空。禁用态只降透明度、不给点击。
///
/// 仓片抽屉的勾选行也用它 —— 同一颗方框，不另画一个（两处长不一样就是两个控件）。
pub(crate) fn box_mark(tri: Tri, disabled: bool) -> AnyElement {
    let mark = match tri {
        Tri::All => "✓",
        Tri::Some => "–",
        Tri::None => "",
    };
    let on = tri != Tri::None;
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(t().d(13.))
        .h(t().d(13.))
        .rounded(t().r(3.))
        .border(t().d(1.))
        .border_color(rgb(if on { t().p.accent } else { t().p.line_strong }))
        .bg(rgb(if on { t().p.accent } else { t().p.panel }))
        .text_size(t().fs(9.))
        .text_color(rgb(if on { t().p.on_accent } else { muted() }))
        .when(disabled, |el| el.opacity(0.35))
        .child(mark)
        .into_any_element()
}

/// 选择模式里的一行：勾选框 + 名字 + 档位 chip + 引用数 + 摘要 + 类别。
///
/// 与浏览态那行（`resources::row_btn`）刻意分开：浏览态点一下是进详情，
/// 选择态点一下只勾选 —— 一个元素两种语义最容易误选。
pub(crate) fn row(
    name: &str,
    summary: &str,
    chip: (&'static str, u32, bool),
    category: &str,
    kind: ExtKind,
    desk: &Desktop,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let st = &desk.resources.batch;
    let checked = st.is_selected(name);
    let selectable = row_selectable(name, kind);
    let show_box = shows_checkbox(st, name, kind);
    let refs = st.refs_of(name);
    let (chip_label, chip_color, _) = chip;
    let box_name = name.to_string();
    let row_name = name.to_string();

    div()
        .id(ElementId::Name(format!("res-batch-row-{name}").into()))
        .flex()
        .items_start()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(8.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(if checked { t().p.accent_soft } else { t().p.panel }))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .when(show_box, |el| {
            el.child(
                div()
                    .id(ElementId::Name(format!("res-batch-box-{box_name}").into()))
                    .pt(t().d(2.))
                    .cursor_pointer()
                    .child(box_mark(
                        if checked { Tri::All } else { Tri::None },
                        !selectable,
                    ))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.ext_batch_toggle_row(box_name.clone(), kind, cx);
                    })),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap(t().d(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t().d(6.))
                        .child(
                            div()
                                .text_size(t().fs(12.5))
                                .text_color(rgb(text_color()))
                                .child(name.to_string()),
                        )
                        .when(!chip_label.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(chip_color))
                                    .child(chip_label),
                            )
                        })
                        .when_some(refs.filter(|n| *n > 0), |el, n| {
                            el.child(
                                div()
                                    .text_size(t().fs(10.))
                                    .text_color(rgb(muted()))
                                    .child(format!("{n} 处引用")),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .line_height(t().d(16.))
                        .text_color(rgb(muted()))
                        .child(summary.to_string()),
                )
                .child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.faint))
                        .child(if category.is_empty() {
                            "—".to_string()
                        } else {
                            category.to_string()
                        }),
                ),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.ext_batch_toggle_row(row_name.clone(), kind, cx);
        }))
        .into_any_element()
}

/// 垃圾站那一行（选择模式）：勾选框 + 名字 + 条目名 + 时间。
pub(crate) fn trash_row(
    name: &str,
    entry: &str,
    stamp: &str,
    desk: &Desktop,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let checked = desk.resources.batch.is_selected(name);
    let row_name = name.to_string();
    div()
        .id(ElementId::Name(format!("res-batch-trash-{entry}").into()))
        .flex()
        .items_start()
        .gap(t().d(8.))
        .px(t().d(12.))
        .py(t().d(8.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(if checked { t().p.accent_soft } else { t().p.panel }))
        .hover(|el| el.bg(rgb(t().p.row_hover)))
        .child(
            div()
                .pt(t().d(2.))
                .child(box_mark(if checked { Tri::All } else { Tri::None }, false)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap(t().d(2.))
                .child(
                    div()
                        .text_size(t().fs(12.5))
                        .text_color(rgb(text_color()))
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .font_family("JetBrainsMono")
                        .text_size(t().fs(10.5))
                        .text_color(rgb(muted()))
                        .child(format!("{entry} · {stamp}")),
                ),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            // 垃圾站里的条目都能装回来（核心三条根本进不了这儿），所以一律可勾。
            match this.resources.batch.toggle(&row_name, true) {
                Toggle::Blocked => {}
                _ => cx.notify(),
            }
        }))
        .into_any_element()
}

/// 底部条（52px）：`N 项已选 · 换类别 · 归档 · 清除 · 退出`；
/// 垃圾站态换成「从垃圾站恢复」。勾 0 条时按钮照旧可点（点了给一句 toast）。
pub(crate) fn bottom_bar(desk: &Desktop, trash: bool, cx: &mut Context<Desktop>) -> AnyElement {
    let n = desk.resources.batch.sel.len();
    let busy = desk.resources.batch.busy;
    let mut bar = div()
        .flex_none()
        .h(t().d(BOTTOM_BAR_H))
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(12.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(text_color()))
                .child(format!("{n} 项已选")),
        );

    if trash {
        bar = bar.child(bar_btn(
            "res-batch-restore",
            "从垃圾站恢复",
            BarTone::Primary,
            busy,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.ext_batch_ask(BatchAsk::Restore, cx);
            }),
        ));
    } else {
        bar = bar
            .child(bar_btn(
                "res-batch-cat",
                "换类别",
                BarTone::Plain,
                busy,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.ext_batch_ask(BatchAsk::Category, cx);
                }),
            ))
            .child(bar_btn(
                "res-batch-archive",
                "归档",
                BarTone::Warn,
                busy,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.ext_batch_ask(BatchAsk::Archive, cx);
                }),
            ));
    }

    bar.child(div().flex_1())
        .child(bar_btn(
            "res-batch-clear",
            "清除",
            BarTone::Ghost,
            busy,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.resources.batch.sel.clear();
                cx.notify();
            }),
        ))
        .child(bar_btn(
            "res-batch-exit",
            "退出",
            BarTone::Ghost,
            busy,
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.ext_batch_exit(cx);
            }),
        ))
        .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BarTone {
    Plain,
    Primary,
    Warn,
    Ghost,
}

fn bar_btn(
    id: &'static str,
    label: &'static str,
    tone: BarTone,
    busy: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg, bordered) = match tone {
        BarTone::Plain => (Some(t().p.hover), t().p.text_2, false),
        BarTone::Primary => (Some(t().p.accent), t().p.on_accent, false),
        // 归档用 warn：它不是删除，但也不是随手能撤销的一步（票面钉的 warn 色）。
        BarTone::Warn => (Some(t().p.warn_soft), t().p.danger_fg, true),
        BarTone::Ghost => (None, t().p.text_2, true),
    };
    let mut el = div()
        .id(ElementId::Name(id.into()))
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(26.))
        .px(t().d(10.))
        .rounded(t().r(7.))
        .text_size(t().fs(11.5))
        .text_color(rgb(fg))
        .when_some(bg, |el, bg| el.bg(rgb(bg)))
        .when(bordered, |el| {
            el.border(t().d(1.)).border_color(rgb(if tone == BarTone::Warn {
                t().p.warn
            } else {
                t().p.line
            }))
        })
        .when(busy, |el| el.opacity(0.6))
        .child(label.to_string());
    if !busy {
        el = el.on_click(on_click);
    }
    el.into_any_element()
}

/// 换类别弹层（420）：类别词表 + 各类别条数 + 「会跳过 N 项（已是该类别）」。
pub(crate) fn render_category_picker(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(picker) = desk.resources.batch.picker.as_ref() else {
        return div().into_any_element();
    };
    let picked = picker.pick.clone();
    let names = desk.resources.batch.selected_names();
    // 各类别现有条数：口径跟列表一样（`items[].category`），不从行上凑第二份。
    let mut counts: HashMap<String, usize> = HashMap::new();
    if let Some(view) = desk.resources.ext_view() {
        for item in &view.exts.items {
            if let Some(cat) = item.category.clone() {
                *counts.entry(cat).or_default() += 1;
            }
        }
    }
    let cats = desk
        .resources
        .ext_cats
        .as_ref()
        .map(|c| c.categories.clone())
        .unwrap_or_default();

    let rows = desk.ext_batch_selected_rows();
    let skip = picked
        .as_deref()
        .map(|cat| plan_category(&rows, cat).1.len())
        .unwrap_or(0);
    let total = names.len();

    let mut list = div()
        .id("res-batch-cats")
        .flex()
        .flex_col()
        .gap(t().d(2.))
        .max_h(t().d(260.))
        .overflow_y_scroll();
    for cat in &cats {
        let on = picked.as_deref() == Some(cat.as_str());
        let cat_own = cat.clone();
        list = list.child(
            div()
                .id(ElementId::Name(format!("res-batch-cat-{cat}").into()))
                .flex()
                .items_center()
                .justify_between()
                .px(t().d(8.))
                .py(t().d(6.))
                .rounded(t().r(6.))
                .cursor_pointer()
                .when(on, |el| el.bg(rgb(t().p.accent_soft)))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .text_size(t().fs(12.))
                        .text_color(rgb(if on { t().p.accent_fg } else { text_color() }))
                        .child(cat.clone()),
                )
                .child(
                    div()
                        .text_size(t().fs(10.5))
                        .text_color(rgb(muted()))
                        .child(format!("{} 条", counts.get(cat).copied().unwrap_or(0))),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.resources.batch.picker = Some(CategoryPicker {
                        pick: Some(cat_own.clone()),
                    });
                    cx.notify();
                })),
        );
    }

    let mut panel = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(420.))
        .p(t().d(18.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .shadow_lg()
        .child(
            div()
                .text_size(t().fs(13.5))
                .text_color(rgb(text_color()))
                .child(format!("把 {total} 项换成同一类别")),
        )
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child(names.join("、")),
        )
        .child(list);

    if let Some(cat) = picked.clone() {
        panel = panel.child(
            div()
                .text_size(t().fs(11.))
                .line_height(t().d(17.))
                .text_color(rgb(if skip > 0 { t().p.warn } else { t().p.text_2 }))
                .child(if skip > 0 {
                    format!("其中 {skip} 项已经是「{cat}」，会跳过（不重复写 nous.json）")
                } else {
                    format!("{total} 项都会改成「{cat}」，各自写一次 nous.json。")
                }),
        );
    }

    let mut apply = div()
        .id("res-batch-cat-apply")
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(12.))
        .rounded(t().r(7.))
        .text_size(t().fs(11.5))
        .bg(rgb(t().p.accent))
        .text_color(rgb(t().p.on_accent))
        .child(format!("应用到 {total} 项"));
    apply = match picked.clone() {
        Some(cat) => apply.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.ext_batch_pick_category(cat.clone(), cx);
        })),
        None => apply.opacity(0.45),
    };

    panel
        .child(
            div()
                .flex()
                .justify_end()
                .gap(t().d(8.))
                .child(
                    div()
                        .id("res-batch-cat-cancel")
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(t().d(28.))
                        .px(t().d(10.))
                        .rounded(t().r(7.))
                        .border(t().d(1.))
                        .border_color(rgb(t().p.line))
                        .text_size(t().fs(11.5))
                        .text_color(rgb(t().p.text_2))
                        .hover(|el| el.bg(rgb(t().p.hover)))
                        .child("取消")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.resources.batch.picker = None;
                            cx.notify();
                        })),
                )
                .child(apply),
        )
        .into_any_element()
}

/// 半失败结果面板（500）：`N 成功 · M 未变 · 共 K 项` + 逐行 `✓ / ✕ / –`。
///
/// **绝不合一句「部分失败」**：哪条没成、引擎说了什么，一行一条。
pub(crate) fn render_result(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(r) = desk.resources.batch.result.as_ref() else {
        return div().into_any_element();
    };
    let rows = result_rows(r);
    let mut list = div()
        .id("res-batch-result")
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .max_h(t().d(300.))
        .overflow_y_scroll();
    for (mark, name, why) in rows {
        let bad = mark == "✕";
        let skipped = mark == "–";
        list = list.child(
            div()
                .flex()
                .items_start()
                .gap(t().d(8.))
                .py(t().d(3.))
                .child(
                    div()
                        .flex_none()
                        .w(t().d(12.))
                        .text_size(t().fs(11.5))
                        .text_color(rgb(if bad {
                            t().p.danger_fg
                        } else if skipped {
                            t().p.warn
                        } else {
                            t().p.ok_fg
                        }))
                        .child(mark),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(t().d(2.))
                        .child(
                            div()
                                .text_size(t().fs(12.))
                                .text_color(rgb(text_color()))
                                .child(name),
                        )
                        .when(!why.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(t().fs(11.))
                                    .line_height(t().d(16.))
                                    .text_color(rgb(if bad { t().p.danger_fg } else { muted() }))
                                    .child(why),
                            )
                        }),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .w(t().d(500.))
        .p(t().d(18.))
        .rounded(t().r(12.))
        .bg(rgb(t().p.overlay))
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(t().d(8.))
                .child(
                    div()
                        .text_size(t().fs(13.5))
                        .text_color(rgb(text_color()))
                        .child(r.op.title()),
                )
                .child(
                    div()
                        .text_size(t().fs(11.))
                        .text_color(rgb(muted()))
                        .child(summary_line(r)),
                ),
        )
        .child(list)
        .child(
            div().flex().justify_end().child(
                div()
                    .id("res-batch-ack")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(t().d(28.))
                    .px(t().d(12.))
                    .rounded(t().r(7.))
                    .bg(rgb(t().p.accent))
                    .text_color(rgb(t().p.on_accent))
                    .text_size(t().fs(11.5))
                    .hover(|el| el.opacity(0.9))
                    .child("知道了")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.ext_batch_ack(cx);
                    })),
            ),
        )
        .into_any_element()
}

/// 归档 / 恢复确认层里那块「列全部所选 + 引用警告」。
///
/// 420 的通用确认层装不下这些，所以批量确认层宽到 480（票面钉的）；
/// 内容由这里给，`resource_write::render_confirm` 只负责摆位置。
pub(crate) fn confirm_extra(desk: &Desktop, act: ConfirmAct) -> AnyElement {
    let st = &desk.resources.batch;
    let names = st.selected_names();
    let mut list = div()
        .id("res-batch-confirm-names")
        .flex()
        .flex_col()
        .gap(t().d(2.))
        .max_h(t().d(180.))
        .overflow_y_scroll();
    for name in &names {
        let refs = st.refs_of(name);
        list = list.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(t().d(6.))
                .py(t().d(3.))
                .child(
                    div()
                        .text_size(t().fs(11.5))
                        .text_color(rgb(text_color()))
                        .child(name.clone()),
                )
                .when_some(refs.filter(|n| *n > 0), |el, n| {
                    el.child(
                        div()
                            .text_size(t().fs(10.5))
                            .text_color(rgb(muted()))
                            .child(format!("{n} 处引用")),
                    )
                }),
        );
    }

    let with_refs = st.refs_names();
    let total = st.refs_total();
    let mut out = div().flex().flex_col().gap(t().d(8.)).child(
        div()
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .p(t().d(4.))
            .child(list),
    );
    if !with_refs.is_empty() {
        let head = if act == ConfirmAct::BatchRestore {
            format!(
                "其中 {} 项原被引用，共 {total} 处 —— 恢复后引用自动接上",
                with_refs.len()
            )
        } else {
            format!(
                "其中 {} 项被引用，共 {total} 处 —— 归档后这些会变红",
                with_refs.len()
            )
        };
        let mut warn = div()
            .flex()
            .flex_col()
            .gap(t().d(2.))
            .p(t().d(8.))
            .rounded(t().r(7.))
            .bg(rgb(t().p.warn_soft))
            .child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.danger_fg))
                    .child(head),
            );
        for name in &with_refs {
            let n = st.refs_of(name).unwrap_or(0);
            warn = warn.child(
                div()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.danger_fg))
                    .child(format!("{name} 被 {n} 个触发器 / 会话用着")),
            );
        }
        out = out.child(warn);
    }
    // 404 / 没查到的那几条：**不知道 ≠ 没人用**。诚实说一句，不画成「0 处引用」。
    let unknown: Vec<&String> = names
        .iter()
        .filter(|n| !st.refs_known(n))
        .collect();
    if !unknown.is_empty() {
        let list: Vec<String> = unknown.iter().map(|n| (*n).clone()).collect();
        out = out.child(
            div()
                .text_size(t().fs(10.5))
                .line_height(t().d(15.))
                .text_color(rgb(muted()))
                .child(format!(
                    "{} 的引用没查到（引擎 404 / 老版本）—— 不知道不等于没人用",
                    list.join("、")
                )),
        );
    }
    out.into_any_element()
}

/// 批量确认层的标题 / 正文 / 按钮文案（`Confirm` 那边只转发过来）。
pub(crate) fn confirm_title(act: ConfirmAct, n: usize, category: &str) -> String {
    match act {
        ConfirmAct::BatchCategory => format!("把 {n} 项改成「{category}」？"),
        ConfirmAct::BatchRestore => format!("从垃圾站恢复 {n} 项？"),
        _ => format!("归档 {n} 项？"),
    }
}

pub(crate) fn confirm_body(act: ConfirmAct, n: usize, category: &str) -> String {
    match act {
        ConfirmAct::BatchCategory => format!(
            "逐条写一次 nous.json（{n} 项各一条提交）；已是「{category}」的会跳过，不重复写。"
        ),
        ConfirmAct::BatchRestore => {
            "目录搬回扩展根并重新参与加载；原来被引用的恢复后自动接上。".into()
        }
        _ => "目录移进 .archive/ 并提交 —— 可随时恢复，不是永久删除。逐条执行，失败的那条会逐条点名，已成功的不会回滚。".into(),
    }
}

pub(crate) fn confirm_yes(act: ConfirmAct, n: usize) -> String {
    match act {
        ConfirmAct::BatchCategory => format!("改 {n} 项"),
        ConfirmAct::BatchRestore => format!("恢复 {n} 项"),
        _ => format!("归档 {n} 项"),
    }
}
