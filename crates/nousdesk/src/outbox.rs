//! 离线发件箱（Desk#60 · demo 03-B **方案 B**：显式抽屉，可看 / 可编辑 / 可撤回 / 按序发送）。
//!
//! ## 它解决什么
//!
//! 引擎够不着的时候（笔记本换了网、j1900 在重启、家里路由器抽了），回车仍然要
//! **把字留住**。今天的 `send()` 遇到没 `engine` 就 `return false`，字停在输入框里
//! 还算走运；发出去才失败的那一半直接进红条，用户只能自己复制粘贴回去。
//!
//! 所以这里是一份**本机队列**：发不出去的每一条进 `outbox.json`，能发的时候按
//! `created_at` 升序逐条补发。队列**只在**连接从 `Waiting`/`Offline` 跃迁到 `Online`
//! 的那一次 flush（`app.rs::link_up`），不另起轮询 —— 在线状态只有 `nous_engine::link`
//! 一份（Desk#62），这里不造第二个。
//!
//! ## 三条边界
//!
//! - **不是引擎真相**：不写引擎、不上报；引擎有的东西（历史、置顶、未读）不在这里存。
//!   它和 `recent.json` / `drafts.json` 同一类：这台机器的使用痕迹，丢了不该拦启动。
//! - **不伪造已发送**：离线时**不往聊天里插乐观气泡**（重连后历史里会有真的那条，
//!   两条并排就是假的）。待发的只在抽屉里，聊天区顶多一行「N 条待发」。
//! - **幂等靠一个锚**：一条消息的 `anchor`（= `requestId`）入队时生成一次，之后
//!   重试、重启后补发、手动「立即发送」**全部原样复用**（`坑.md` 99：重放不落第二条）。
//!   编辑正文才换锚 —— 正文变了就是另一条消息，复用旧锚会被引擎当成重放**丢掉**。
//!
//! ## 盘上形状
//!
//! `~/.local/share/nousdesk/outbox.json` = `{"v":1,"items":[…]}`：
//!
//! - 版本位留给以后迁移（`recent.json` 是裸 map，没版本位）；
//! - **tmp + rename** 原子写（写一半崩了，盘上还是上一份完整的）；
//! - 条数 + 字节双上限（正文比时间戳大得多，按条数算挡不住长粘贴）；
//! - 读的时候**坏条目只丢那一条**，不废整份（手改过 / 别的版本写的都可能）。
//!
//! 判定逻辑（该发哪一条、失败算留还是算坏、上限怎么裁、文案怎么拼）全是**纯函数**，
//! 单测直接钉；真实路径只在 `path()/load()/save()` 这三个门里出现，测试只碰 `temp_dir()`。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::*;
use nous_engine::EngineError;

use crate::app::Desktop;

/// 这一帧的皮（和 `link_bar.rs` / `rename_box.rs` 同一个写法）。
fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

const DIR: &str = "nousdesk";
const FILE: &str = "outbox.json";
/// 盘上的格式版本。以后要改字段形状就认它，读到不认识的版本也尽量按认得的字段读
/// （宁可多捞回几条消息，也不要因为版本号把用户的话吞掉）。
///
/// Desk-A4（#83）：`2` = 条目多了忙时策略（`busy`）与 abort 策略（`abort`）。
/// v1 的文件读进来按缺省策略（`queue` / `withdraw`），不升版本也能用。
///
/// Desk#105：`3` = 条目多了 `db`（库维度）。v2 的文件读进来按 `default` 领养，
/// 写回时升到 v3。`db` 有 `#[serde(default)]`，缺省就是 `default` —— 读旧格式不会吞消息。
pub(crate) const VERSION: u64 = 3;

/// 最多留多少条。离线一整天也就几十条，200 够用；再多说明出事了，得留个上限。
pub(crate) const MAX_ITEMS: usize = 200;
/// 队列里**正文总字节**上限。按条数算挡不住长粘贴（一条 200 KB 就够呛），
/// 按字节算才有意义。256 KB ≈ 8 万汉字。
pub(crate) const MAX_BYTES: usize = 256 * 1024;

/// 抽屉面板的宽度（demo 03-B 是 340px）。
const PANEL_W: f32 = 340.;

// ── 条目 ─────────────────────────────────────────────────────────────

/// 忙时发送策略（Desk-A4）：这条消息**被引擎受理时**带哪个 `whenBusy`。
///
/// 存进条目的原因：离线入队时用户选了什么，重启恢复后必须**同策略**补发
/// （判据：离线两条 → Desk 重启 → 恢复，同锚、同会话、同策略、同顺序）。
///
/// 取值域照 Nous 契约（`capabilities.agent.whenBusy` 的封闭清单）：
/// 部署引擎收 `queue` / `interrupt` / `followUp`（后者是 `queue` 的别名）；
/// `steer` / `reject` 还没接线（`agent.features.steer = false`）—— 存着是为了
/// 引擎接上后不用再升一次版本。
#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum BusyPolicy {
    /// 忙时排队（引擎默认；v1 迁移的缺省）。
    #[default]
    Queue,
    /// 忙时先打断当前轮再发（`interrupt`）。
    Interrupt,
    /// 忙时排到这一轮之后（`followUp`，部署引擎的 `queue` 别名）。
    FollowUp,
    /// 忙时插进当前 run 下一步（`steer`，引擎接线后可用）。
    Steer,
}

impl BusyPolicy {
    /// 发给引擎的 `whenBusy` 字面量（camelCase）。
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Interrupt => "interrupt",
            Self::FollowUp => "followUp",
            Self::Steer => "steer",
        }
    }
}

/// abort 时这条排队输入怎么办（Desk-A4）：`onAbort` 契约的取值域。
///
/// `withdraw`（缺省）：abort 时撤掉排队输入；`keep`：留着下一轮答。
/// 部署引擎的 HTTP 侧还没接这个字段（库面 `SubmissionDraft` 已有）——
/// 存着是为了引擎接线后同策略恢复。
#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AbortPolicy {
    /// abort 时撤掉（缺省；v1 迁移的缺省）。
    #[default]
    Withdraw,
    /// abort 时留着，答下一轮。
    Keep,
}

impl AbortPolicy {
    /// 发给引擎的 `onAbort` 字面量（camelCase）。
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Withdraw => "withdraw",
            Self::Keep => "keep",
        }
    }
}

/// 一条待发的消息。
///
/// `id` 是**条目身份证**（抽屉的行 / 撤回 / 编辑都按它找），**编辑时不变**；
/// `anchor` 是幂等锚，编辑（正文变了）时**必须换**。两者分开存就是为了这两条互不干扰。
///
/// Desk-A4（#83）起多了 `busy` / `abort`：这条消息被引擎受理时带什么策略。
/// 两个字段都是 `#[serde(default)]` —— v1 文件（无这两个键）读进来就是
/// `Queue` / `Withdraw`，迁移不丢条目。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Item {
    pub id: String,
    /// 这个会话属于哪个库（Desk#105）。不同库的会话 id 会重复，补发时要能认出
    /// 这一条是往哪个库发的（路由归 #106，这里只把库记在条目里，别丢）。
    /// v2 旧文件没有这个键 → 缺省 `default`（`#[serde(default)]`）。
    #[serde(default = "default_db")]
    pub db: String,
    pub session: i64,
    pub text: String,
    /// `requestId`：入队时生成一次，之后所有重发原样复用。
    pub anchor: String,
    /// 入队时刻（unix 秒）。flush 按它升序发。
    pub created_at: u64,
    /// 已经试过几次（第一次入队 = 1）。
    #[serde(default)]
    pub attempts: u32,
    /// 忙时策略（v1 缺省 `Queue`）。
    #[serde(default)]
    pub busy: BusyPolicy,
    /// abort 策略（v1 缺省 `Withdraw`）。
    #[serde(default)]
    pub abort: AbortPolicy,
}

impl Item {
    /// 带策略建一条（Desk-A4）：离线入队时用户选的忙时语义原样存下。
    /// `db` = 这条属于哪个库（Desk#105）；现在恒为 `default`，但存下来以备 #106 路由。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn with_policy(
        db: &str,
        session: i64,
        text: &str,
        anchor: String,
        now: u64,
        busy: BusyPolicy,
        abort: AbortPolicy,
    ) -> Self {
        Self {
            id: new_id(),
            db: db.to_string(),
            session,
            text: text.to_string(),
            anchor,
            created_at: now,
            attempts: 0,
            busy,
            abort,
        }
    }

    /// 发给引擎的 `onAbort` 字面量（`None` = 不带这个键，引擎缺省 withdraw）。
    ///
    /// 部署引擎的 HTTP `SubmitBody` 还没有这个字段 —— 协议层按契约发了会被
    /// 当未知字段忽略；引擎接线后自然生效（见 `wire.md`「合同外调用」）。
    pub(crate) fn on_abort(&self) -> Option<&str> {
        match self.abort {
            AbortPolicy::Withdraw => None,
            AbortPolicy::Keep => Some("keep"),
        }
    }

    /// 抽屉里那一行摘要：首行、压掉换行、截断（长粘贴不能把抽屉撑爆）。
    pub(crate) fn summary(&self) -> String {
        summary(&self.text)
    }

    /// 正文多少字（**字符**，不是字节：中文一字一节才符合直觉）。
    pub(crate) fn chars(&self) -> usize {
        self.text.chars().count()
    }
}

/// 首行摘要：换行压成空格，最多 60 字。
pub(crate) fn summary(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(60).collect();
    if flat.chars().count() > 60 {
        out.push('…');
    }
    out
}

/// 多久之前。**纯函数**，`now` 由调用方给（不读墙钟，测试不用等）。
pub(crate) fn ago(now: u64, created_at: u64) -> String {
    let d = now.saturating_sub(created_at);
    match d {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", d / 60),
        3600..=86_399 => format!("{} 小时前", d / 3600),
        86_400..=604_799 => format!("{} 天前", d / 86_400),
        _ => format!("{} 周前", d / 604_800),
    }
}

/// 条目身份证：`ob-{nanos}-{pid}`。和 `retry::anchor()` 共用
/// [`crate::local_store::unique_nanos`]（同纳秒也不撞），但前缀不同 —— 抽屉的行 id
/// 和幂等锚长得一样会让人分不清哪个能换。
pub(crate) fn new_id() -> String {
    format!("ob-{}-{}", crate::local_store::unique_nanos(), std::process::id())
}

/// 旧条目（v2 及以前）没有 `db` 键时用的缺省库。
fn default_db() -> String {
    crate::local_store::DEFAULT_DB.to_string()
}

// ── 队列 ─────────────────────────────────────────────────────────────

/// 队列本身。内存里就是一条**按 `created_at` 升序**的 `Vec`（flush 按这个顺序发）。
///
/// `bad` / `edit` 是**纯界面状态**，不落盘：
/// - `bad`：4xx（请求本身错）试几次都一样，标出来不再自动发；重启后重试一次也无害；
/// - `edit`：抽屉里正在内联编辑哪一条。
///
/// 放一起是因为「撤回一条正在编辑的」这种交叉情况只该有一处管。
#[derive(Clone, Debug, Default)]
pub(crate) struct Outbox {
    items: Vec<Item>,
    bad: std::collections::HashSet<String>,
    edit: Option<String>,
    /// 刚点了「编辑」：等渲染那一帧（手上有 `window`）再填初值 + 抢焦点。
    fresh: std::cell::Cell<bool>,
}

impl Outbox {
    /// `~/.local/share/nousdesk/outbox.json`（Windows 是 `%LOCALAPPDATA%`）。
    pub(crate) fn path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|dir| dir.join(DIR).join(FILE))
    }

    /// **任何失败都回空队**：没文件、没目录、写坏了 —— 队列没了只是「这一层不在了」，
    /// 不能拦启动。
    pub(crate) fn load() -> Self {
        Outbox::path()
            .map(|path| Outbox::load_from(&path))
            .unwrap_or_default()
    }

    pub(crate) fn save(&self) -> Result<PathBuf, String> {
        let path = Outbox::path().ok_or_else(|| "找不到数据目录".to_string())?;
        self.save_to(&path)?;
        Ok(path)
    }

    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn get(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    /// 这一条是不是「发不出去」的坏条目（4xx 试过）。
    pub(crate) fn is_bad(&self, id: &str) -> bool {
        self.bad.contains(id)
    }

    /// 入队。返回之后队列里还剩几条（UI 拿它拼「已进发件箱 N」）。
    pub(crate) fn enqueue(&mut self, item: Item) -> usize {
        self.items.push(item);
        self.sort();
        self.trim();
        self.items.len()
    }

    /// 撤回：整条删掉。返回被删的那条（调用方记日志用）。
    pub(crate) fn remove(&mut self, id: &str) -> Option<Item> {
        self.bad.remove(id);
        if self.edit.as_deref() == Some(id) {
            self.edit = None;
            self.fresh.set(false);
        }
        let pos = self.items.iter().position(|i| i.id == id)?;
        Some(self.items.remove(pos))
    }

    /// 编辑正文。**必须换锚**（正文变了 = 另一条消息，复用旧锚会被引擎当重放丢掉）。
    /// 空正文打回（`false`），条目原样留着 —— 撤回是另一颗按钮的事。
    pub(crate) fn edit(&mut self, id: &str, text: &str, anchor: &str) -> bool {
        let trimmed_empty = text.trim().is_empty();
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        if trimmed_empty {
            return false;
        }
        item.text = text.to_string();
        item.anchor = anchor.to_string();
        // 改过的条目值得从头再试：次数归零，坏标记摘掉。
        item.attempts = 0;
        self.bad.remove(id);
        self.edit = None;
        self.fresh.set(false);
        true
    }

    /// 改一条的忙时 / abort 策略（Desk-A4）。策略跟着条目走：
    /// 重启恢复时 pump 从条目读，UI 不另存一份。
    #[cfg_attr(not(test), expect(dead_code, reason = "抽屉 UI 落地后消费（demo 定案）"))]
    pub(crate) fn edit_policy(&mut self, id: &str, busy: BusyPolicy, abort: AbortPolicy) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.busy = busy;
            item.abort = abort;
        }
    }

    /// 记一次尝试（发失败了、留在队列里等下一次）。
    pub(crate) fn note_attempt(&mut self, id: &str) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.attempts = item.attempts.saturating_add(1);
        }
    }

    /// 标成坏条目：不再自动发（抽屉里仍然能编辑 / 撤回）。
    pub(crate) fn mark_bad(&mut self, id: &str) {
        self.bad.insert(id.to_string());
    }

    /// **flush 的下一步该干什么**（纯函数，IO 循环在 `app.rs`）。
    ///
    /// `current_db` / `current_online` = **当前库**的身份与那条 `Link` 的状态。
    /// - 当前库的条目：只有当前库在线才发（离线一条都不发，判据只认 `Link`）；
    /// - 别的库的条目：**不看当前库的 `Link`** —— 当前库离线不能饿死别的库。别的库没有
    ///   自己的 `Link`，就先试着发，打不通（503 / 网络）由 `verdict` 判 `Later` 留在队里
    ///   等下一次跃迁，不会丢。
    ///
    /// `None` = 现在不该发（队列空了 / 剩下的都坏了 / 只剩当前库离线的那几条）。
    /// `Some` = 发这一条，且一定是 `created_at` 最小的**可发**那条。
    pub(crate) fn next_step(&self, current_db: &str, current_online: bool) -> Option<Item> {
        self.items
            .iter()
            .find(|i| !self.bad.contains(&i.id) && (i.db != current_db || current_online))
            .cloned()
    }

    // ── 抽屉的编辑态 ────────────────────────────────────────────────

    pub(crate) fn editing(&self) -> Option<&str> {
        self.edit.as_deref()
    }

    pub(crate) fn begin_edit(&mut self, id: &str) {
        self.edit = Some(id.to_string());
        self.fresh.set(true);
    }

    /// 该不该在这一帧填初值 + 抢焦点。问一次就作废（和 `rename_box` 同一个套路：
    /// 点「编辑」那条路手上没有 `window`）。
    pub(crate) fn take_fresh(&self) -> Option<(String, String)> {
        if !self.fresh.replace(false) {
            return None;
        }
        let id = self.edit.clone()?;
        let text = self.get(&id)?.text.clone();
        Some((id, text))
    }

    pub(crate) fn cancel_edit(&mut self) {
        self.edit = None;
        self.fresh.set(false);
    }

    // ── 盘上两步（可测，不碰真实路径 / 时钟）──────────────────────────

    pub(crate) fn load_from(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Outbox::default();
        };
        // 顶层按 `Value` 收：`items` 里坏一条不能把整份读废（手改过 / 别的版本写的都可能）。
        let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
            log::warn!("outbox.json 不是 JSON，按空队列处理：{}", path.display());
            return Outbox::default();
        };
        let v = root.get("v").and_then(|v| v.as_u64()).unwrap_or(0);
        if v != VERSION {
            log::warn!("outbox.json 版本位是 {v}（认得的是 {VERSION}），按认得的字段尽量读");
        }
        let Some(raw) = root.get("items").and_then(|i| i.as_array()) else {
            return Outbox::default();
        };
        let mut out = Outbox::default();
        let mut dropped = 0usize;
        for value in raw {
            match serde_json::from_value::<Item>(value.clone()) {
                Ok(item) if !item.id.is_empty() && !item.anchor.is_empty() => {
                    out.items.push(item)
                }
                _ => dropped += 1,
            }
        }
        if dropped > 0 {
            log::warn!("outbox.json 里有 {dropped} 条读不动，只丢了这几条");
        }
        out.sort();
        // 旧版本（v1 无策略 / v2 无 db）→ 一次性迁移写回新版（原子 rename）。
        // 只对**更旧**的版本写回：v > VERSION（将来格式）只读不写，免得把不认识的字段抹掉。
        // 幂等：写回后 v == VERSION，下次不再进来。
        if v < VERSION {
            if let Err(e) = out.save_to(path) {
                log::warn!("outbox.json 迁移写回失败（不影响队列，下次再试）：{e}");
            }
        }
        out
    }

    /// tmp + rename 的原子写：写一半崩了，盘上还是上一份完整的。
    /// 这一步与 `draft_store::save_to` 共用 [`crate::local_store::write_atomic`]。
    pub(crate) fn save_to(&self, path: &Path) -> Result<(), String> {
        #[derive(serde::Serialize)]
        struct File<'a> {
            v: u64,
            items: &'a [Item],
        }
        let text = serde_json::to_string(&File {
            v: VERSION,
            items: &self.items,
        })
        .map_err(|e| format!("序列化失败：{e}"))?;
        crate::local_store::write_atomic(path, &text)
    }

    /// 按 `created_at` 升序。**稳定排序**：同一秒里入队的两条保持入队先后
    /// （`join(["a","b"])` 那种同秒并发很常见，抖一下顺序就是两句话互换）。
    fn sort(&mut self) {
        self.items.sort_by_key(|i| i.created_at);
    }

    /// 条数 / 字节双上限：超了从**最老的**开始丢，并且**至少留一条** ——
    /// 一条长粘贴本身就超过字节上限时，它也得留着（丢了就是丢用户的话）。
    fn trim(&mut self) {
        let mut dropped: Vec<Item> = Vec::new();
        loop {
            let bytes: usize = self.items.iter().map(|i| i.text.len()).sum();
            let over = self.items.len() > MAX_ITEMS || bytes > MAX_BYTES;
            if !over || self.items.len() <= 1 {
                break;
            }
            let item = self.items.remove(0);
            self.bad.remove(&item.id);
            if self.edit.as_deref() == Some(item.id.as_str()) {
                self.edit = None;
            }
            dropped.push(item);
        }
        for item in &dropped {
            log::warn!(
                "发件箱到上限，丢掉最老的一条（会话 {}，{} 字）",
                item.session,
                item.chars()
            );
        }
    }
}

// ── flush 的判定（纯函数）────────────────────────────────────────────

/// 发失败了：这一条是「留着等下一次」还是「标成坏条目」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// 引擎/网络那边的问题（网络错、5xx、429）：留在队列里继续等，别丢消息。
    Later,
    /// 请求本身错（4xx、地址配错）：再试也是同一个答案，标成坏条目让用户自己看。
    Bad,
}

/// 判据复用 #61 的 `EngineError::retryable()` —— **不另立一套**。
pub(crate) fn verdict(err: &EngineError) -> Verdict {
    if err.retryable() {
        Verdict::Later
    } else {
        Verdict::Bad
    }
}

// ── 渲染（`app.rs` 只递状态和回调）──────────────────────────────────

/// 标题栏那颗按钮 / 状态区那一行用的文案。**一句话只有一个出处**，单测钉形状。
///
/// `online` 来自 `Link`（唯一在线判据）；`n` = 队列里几条。
pub(crate) fn status_text(online: bool, n: usize) -> Option<String> {
    match (n, online) {
        (0, _) => None,
        (n, false) => Some(format!("离线 · 已进发件箱 {n}")),
        (n, true) => Some(format!("发件箱 {n} 条待发")),
    }
}

/// 一次点击的回调（`app.rs` 里一律 `cx.listener(...)` 包出来）。
pub(crate) type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// 带一个 id 的回调（「编辑那一条」/「撤回那一条」/「立即发送那一条」）。
pub(crate) type OnId = Rc<dyn Fn(&String, &mut Window, &mut App)>;

/// 抽屉的回调。`app.rs` 只接这几根线，画法全在这里。
pub(crate) struct Hooks {
    pub close: OnClick,
    /// 点「编辑」：`id` 那一条进内联编辑。
    pub edit: OnId,
    /// 点「取消」/ Esc：退出编辑，不保存。
    pub cancel_edit: OnClick,
    /// 点「保存」：正文从注入的输入框读，**换新锚**后回队。
    pub save: OnClick,
    /// 点「撤回」：整条删掉。
    pub retract: OnId,
    /// 点「立即发送」：不等重连跃迁，现在试一次。
    pub send_now: OnId,
}

/// 抽屉要看的那些**外部**状态（`app.rs` 手里才有：会话名、窗口高度、滚动句柄）。
///
/// 打成一个包是因为 `drawer` 的参数一旦铺开就是 9 个 —— clippy 的
/// `too_many_arguments` 不是噪音，这个函数真该收一收。
pub(crate) struct View<'a> {
    pub outbox: &'a Outbox,
    /// 「编辑」那条的输入框（`Desktop` 持有一份，见 `rename_box` 同一个套路）。
    pub input: &'a Entity<TextareaState>,
    /// 会话 id → 会话名。
    pub name_of: &'a dyn Fn(i64) -> String,
    /// 面板最大高度（按窗口高度算，别顶出聊天区）。
    pub max_h: f32,
    pub hooks: &'a Hooks,
    /// 条目列的滚动句柄 + 滚动条两位。
    pub scroll: &'a ScrollHandle,
    pub bar: (bool, bool),
}

/// 标题栏那颗「发件箱 N」。
///
/// **空队列时调用方整颗不画**（不是灰着）：一个永远点不动的按钮只会占地方。
pub(crate) fn header_button(
    n: usize,
    open: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name("outbox-toggle".into()))
        .flex_none()
        .flex()
        .items_center()
        .gap(t().d(5.))
        .px(t().d(9.))
        .h(t().d(24.))
        .rounded(t().r(6.))
        .border_1()
        .border_color(rgb(if open { t().p.line_strong } else { t().p.line }))
        .bg(rgb(if open { t().p.surface } else { t().p.panel }))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.text_2))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(t().p.hover)))
        .on_click(on_click)
        .child("发件箱")
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.warn))
                .child(n.to_string()),
        )
        .into_any_element()
}

/// 抽屉：盖在聊天区上的浮层（demo 03-B 的右上角那张卡）。
///
/// `max_h` 由调用方按窗口高度给（面板别顶出聊天区）；`name_of` 把会话 id 翻成名字
/// （`app.rs` 手里才有 `sessions`）。
pub(crate) fn drawer(open: bool, view: &View<'_>, cx: &mut Context<Desktop>) -> AnyElement {
    if !open {
        return div().into_any_element();
    }
    let View {
        outbox,
        input,
        name_of,
        max_h,
        hooks,
        scroll,
        bar,
    } = view;
    let max_h = *max_h;
    let bar = *bar;
    let now = crate::local_store::now_secs();
    let close = hooks.close.clone();
    let scrim = {
        let close = close.clone();
        div()
            .id(ElementId::Name("outbox-scrim".into()))
            .absolute()
            .inset_0()
            // 点面板外面 = 收起。**不上深罩子**：这只抽屉只盖聊天区，
            // 把消息压黑等于说「整页都不能用」，那不是它的分量。
            .on_click(move |ev, w, cx| close(ev, w, cx))
    };

    let body = if outbox.items().is_empty() {
        div()
            .flex()
            .flex_col()
            .gap(t().d(4.))
            .px(t().d(14.))
            .py(t().d(18.))
            .text_size(t().fs(11.5))
            .text_color(rgb(t().p.muted))
            .child("发件箱是空的")
            .child("连不上引擎时发的消息会先落到这儿，恢复后按顺序补发。")
            .into_any_element()
    } else {
        let rows: Vec<AnyElement> = outbox
            .items()
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                row(
                    ix + 1,
                    item,
                    outbox.is_bad(&item.id),
                    outbox.editing() == Some(item.id.as_str()),
                    input,
                    name_of(item.session),
                    now,
                    hooks,
                )
            })
            .collect();
        div()
            .id("outbox-list")
            .relative()
            .flex_1()
            .min_h(t().d(0.))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.bar_hover(crate::app::Bar::Outbox, *hovered, cx)
            }))
            .child(
                div()
                    .id("outbox-scroll")
                    .flex()
                    .flex_col()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .children(rows),
            )
            .child(crate::app::scrollbar::overlay(
                "outbox-scrollbar",
                scroll,
                bar.0,
                bar.1,
            ))
            .into_any_element()
    };

    div()
        .absolute()
        .inset_0()
        .child(scrim)
        .child(
            div()
                .id(ElementId::Name("outbox-panel".into()))
                .absolute()
                .top(t().d(8.))
                .right(t().d(8.))
                .w(t().d(PANEL_W))
                .max_h(px(max_h))
                .flex()
                .flex_col()
                .rounded(t().r(10.))
                .border_1()
                .border_color(rgb(t().p.line))
                .bg(rgb(t().p.panel))
                .shadow_lg()
                .overflow_hidden()
                // 面板本体吃掉点击并且 stop：只「吃掉」不够，同一个点击还会继续
                // 传到兄弟那层点击层上（`坑.md` 61），表现成「点抽屉自己关了」。
                .on_click(|_: &ClickEvent, _: &mut Window, cx: &mut App| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(t().d(8.))
                        .px(t().d(14.))
                        .h(t().d(38.))
                        .border_b_1()
                        .border_color(rgb(t().p.line_soft))
                        .bg(rgb(t().p.panel_alt))
                        .child(
                            div()
                                .text_size(t().fs(12.5))
                                .text_color(rgb(t().p.text))
                                .child("发件箱"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_size(t().fs(11.))
                                .text_color(rgb(t().p.muted))
                                .child(if outbox.is_empty() {
                                    "恢复连接后按序发送".to_string()
                                } else {
                                    format!("{} 条 · 恢复连接后按序发送", outbox.len())
                                }),
                        )
                        .child(icon_button("outbox-close", "✕", move |ev, w, cx| {
                            close(ev, w, cx)
                        })),
                )
                .child(body),
        )
        .into_any_element()
}

/// 一条。编辑中就把摘要换成输入框（保存 / 取消）。
#[allow(clippy::too_many_arguments)]
fn row(
    ix: usize,
    item: &Item,
    bad: bool,
    editing: bool,
    input: &Entity<TextareaState>,
    session: String,
    now: u64,
    hooks: &Hooks,
) -> AnyElement {
    let meta = format!(
        "#{ix} · {} · {} 字 · 第 {} 次尝试",
        ago(now, item.created_at),
        item.chars(),
        item.attempts.max(1)
    );

    let on_edit = hooks.edit.clone();
    let on_retract = hooks.retract.clone();
    let on_now = hooks.send_now.clone();
    let on_cancel = hooks.cancel_edit.clone();
    let on_save = hooks.save.clone();
    let id_edit = item.id.clone();
    let id_retract = item.id.clone();
    let id_now = item.id.clone();

    div()
        .id(ElementId::Name(format!("outbox-item-{}", item.id).into()))
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .px(t().d(14.))
        .py(t().d(9.))
        .border_b_1()
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child(div().truncate().child(session))
                .child(div().flex_1())
                .children(bad.then(|| {
                    div()
                        .flex_none()
                        .rounded(t().r(3.))
                        .px(t().d(4.))
                        .py(t().d(1.))
                        .bg(rgb(t().p.danger_soft))
                        .text_color(rgb(t().p.danger_fg))
                        .child("发不出去")
                })),
        )
        .child(if editing {
            div()
                .flex()
                .flex_col()
                .gap(t().d(6.))
                // 多行框：编的是一条**消息**，不是名字。单行框里改一段长文会一行滚到底。
                // 高度封在 6 行（`auto_grow` 的上限在 `Desktop::new`），面板不会被撑爆。
                .child(
                    div()
                        .rounded(t().r(6.))
                        .border_1()
                        .border_color(rgb(t().p.line))
                        .bg(rgb(t().p.surface))
                        .px(t().d(6.))
                        .py(t().d(4.))
                        .max_h(px(140.))
                        .overflow_hidden()
                        .child(
                            Textarea::new(input)
                                .appearance(false)
                                .bordered(false)
                                .text_size(t().fs(12.)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(t().d(8.))
                        .child(chip("outbox-save", "保存并换锚重发", true, move |ev, w, cx| {
                            on_save(ev, w, cx)
                        }))
                        .child(chip("outbox-edit-cancel", "取消", false, move |ev, w, cx| {
                            on_cancel(ev, w, cx)
                        })),
                )
                .into_any_element()
        } else {
            div()
                // 单行 + 省略号（demo 03-B 是一行）：摘要再长也不许把抽屉撑成两行。
                .truncate()
                .text_size(t().fs(12.5))
                .text_color(rgb(t().p.text))
                .child(item.summary())
                .into_any_element()
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.muted))
                .child(meta)
                .child(div().flex_1())
                .children((!editing).then(|| {
                    chip("outbox-edit", "编辑", false, move |_ev, w, cx| {
                        on_edit(&id_edit, w, cx)
                    })
                }))
                .children((!editing && !bad).then(|| {
                    chip("outbox-send-now", "立即发送", false, move |_ev, w, cx| {
                        on_now(&id_now, w, cx)
                    })
                }))
                .child(chip("outbox-retract", "撤回", true, move |_ev, w, cx| {
                    on_retract(&id_retract, w, cx)
                })),
        )
        .into_any_element()
}

/// 抽屉里的小字按钮（demo 03-B 的「撤回」那颗：一行字 + 下划线，不做成实心块）。
fn chip(
    id: &'static str,
    label: &'static str,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .px(t().d(5.))
        .py(t().d(1.))
        .rounded(t().r(4.))
        .text_size(t().fs(11.))
        .text_color(rgb(if danger { t().p.danger } else { t().p.link }))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(t().p.hover)))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// 标题栏那颗 ✕（没有文字，命中区自己做够）。
fn icon_button(
    id: &'static str,
    glyph: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(t().d(20.))
        .h(t().d(20.))
        .rounded(t().r(4.))
        .text_size(t().fs(12.))
        .text_color(rgb(t().p.muted))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(t().p.hover)).text_color(rgb(t().p.text)))
        .on_click(on_click)
        .child(glyph)
        .into_any_element()
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    // 别写 `use super::*;` —— 会把 `gpui_kit::*` 也带进来（`link_bar.rs` 的注释）。
    use super::{
        Item, MAX_BYTES, MAX_ITEMS, Outbox, Verdict, ago, status_text, summary, verdict,
        BusyPolicy, AbortPolicy,
    };
    use nous_engine::EngineError;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nousdesk-outbox-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("nested").join("outbox.json")
    }

    fn item(session: i64, text: &str, at: u64) -> Item {
        item_in("default", session, text, at)
    }

    fn item_in(db: &str, session: i64, text: &str, at: u64) -> Item {
        Item {
            id: super::new_id(),
            db: db.to_string(),
            session,
            text: text.to_string(),
            anchor: format!("desk-{}-1", at),
            created_at: at,
            attempts: 1,
            busy: super::BusyPolicy::Queue,
            abort: super::AbortPolicy::Withdraw,
        }
    }

    fn engine(status: u16) -> EngineError {
        EngineError::Engine {
            status,
            message: String::new(),
            body: None,
        }
    }

    /// 存取往返：正文、**锚**、尝试次数都要一字不差地回来 ——
    /// 锚回不来就等于重启后「再发一遍」，那是丢消息的另一种写法。
    #[test]
    fn 存取往返_锚原样回来() {
        let path = tmp("roundtrip");
        let mut out = Outbox::default();
        out.enqueue(item(2, "把这三天的 git log 整理成周报", 1_700_000_000));
        out.enqueue(item(9, "第二句", 1_700_000_100));
        out.save_to(&path).unwrap();

        let back = Outbox::load_from(&path);
        assert_eq!(back.len(), 2);
        let first = back.items().first().unwrap();
        assert_eq!(first.session, 2);
        assert_eq!(first.text, "把这三天的 git log 整理成周报");
        assert_eq!(first.anchor, "desk-1700000000-1");
        assert_eq!(first.created_at, 1_700_000_000);
        assert_eq!(first.attempts, 1);
        assert_eq!(back.items()[1].session, 9);
    }

    /// Desk-A4（#83）：v2 条目带忙时策略（`busy`）与 abort 策略（`abort`），
    /// 重启恢复后**同策略**补发 —— 离线时选了「随后追问」，重启后不能悄悄变成普通排队。
    #[test]
    fn v2_条目带着忙时与_abort_策略往返() {
        let path = tmp("v2");
        let mut out = Outbox::default();
        out.enqueue(item(2, "追问一句", 1_700_000_000));
        let id = out.items()[0].id.clone();
        out.edit_policy(&id, BusyPolicy::FollowUp, AbortPolicy::Keep);
        out.save_to(&path).unwrap();

        let back = Outbox::load_from(&path);
        assert_eq!(back.len(), 1);
        assert_eq!(back.items()[0].busy, BusyPolicy::FollowUp);
        assert_eq!(back.items()[0].abort, AbortPolicy::Keep);
        // 策略要能跟着条目走（pump 从条目读，而不是从 UI 现猜）。
        let job = back.next_step("default", true).unwrap();
        assert_eq!(job.busy, BusyPolicy::FollowUp);
        assert_eq!(job.on_abort(), Some("keep"));
    }

    /// v1 迁移：旧格式（没有 busy/abort 字段）读进来按默认策略 ——
    /// 队列不能因为格式升级把用户的话吞掉（判据：离线两条 → 重启 → 恢复，
    /// 同锚、同会话、同顺序）。
    #[test]
    fn v1_旧格式迁移成默认策略() {
        let path = tmp("v1migrate");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"v":1,"items":[
                {"id":"a","session":2,"text":"旧的一条","anchor":"desk-1-1","created_at":1,"attempts":0},
                {"id":"b","session":3,"text":"另一条旧的","anchor":"desk-3-3","created_at":2,"attempts":2}
            ]}"#,
        )
        .unwrap();
        let back = Outbox::load_from(&path);
        assert_eq!(back.len(), 2);
        for item in back.items() {
            assert_eq!(item.busy, BusyPolicy::Queue, "v1 缺省 = 普通排队");
            assert_eq!(item.abort, AbortPolicy::Withdraw, "v1 缺省 = abort 撤掉");
        }
        assert_eq!(back.items()[1].attempts, 2, "老字段一字不动");
        // 迁移后能照常存回 v2。
        back.save_to(&path).unwrap();
        let again = Outbox::load_from(&path);
        assert_eq!(again.items()[0].busy, BusyPolicy::Queue);
    }

    /// 混进一条坏数据不能把整份队列读废（手改过 / 别的版本写的都可能）。
    #[test]
    fn 坏条目只丢那一条() {
        let path = tmp("mixed");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"v":1,"items":[
                {"id":"a","session":2,"text":"好的那条","anchor":"desk-1-1","created_at":1,"attempts":0},
                {"id":"b","session":"不是数字","text":"坏","anchor":"x","created_at":2},
                {"text":"没 id 没锚"},
                {"id":"c","session":3,"text":"另一条好的","anchor":"desk-3-3","created_at":3,"attempts":2}
            ]}"#,
        )
        .unwrap();
        let back = Outbox::load_from(&path);
        assert_eq!(back.len(), 2, "两条好的都在");
        assert_eq!(back.items()[0].id, "a");
        assert_eq!(back.items()[1].id, "c");
        assert_eq!(back.items()[1].attempts, 2);
    }

    #[test]
    fn 没文件或者写坏了都回空队() {
        assert!(Outbox::load_from(&tmp("missing")).is_empty());
        let path = tmp("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ 这不是 json").unwrap();
        assert!(Outbox::load_from(&path).is_empty());
        // 版本位不认识也得尽量把条目捞回来，不能因为版本号吞掉用户的话。
        std::fs::write(
            &path,
            r#"{"v":99,"items":[{"id":"a","session":2,"text":"留着","anchor":"desk-1-1","created_at":1}]}"#,
        )
        .unwrap();
        assert_eq!(Outbox::load_from(&path).len(), 1);
    }

    /// 入队按 `created_at` 排序；同一秒里按入队先后（稳定排序）。
    #[test]
    fn 入队按时间排序_同秒按入队先后() {
        let mut out = Outbox::default();
        out.enqueue(item(1, "第三", 300));
        out.enqueue(item(1, "第一", 100));
        out.enqueue(item(1, "第二甲", 200));
        out.enqueue(item(1, "第二乙", 200));
        let texts: Vec<&str> = out.items().iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, vec!["第一", "第二甲", "第二乙", "第三"]);
        assert_eq!(out.len(), 4);
    }

    /// 编辑必须换锚（正文变了 = 另一条消息），并且次数归零、坏标记摘掉。
    #[test]
    fn 编辑正文就换锚() {
        let mut out = Outbox::default();
        let one = item(1, "旧正文", 100);
        let id = one.id.clone();
        let old_anchor = one.anchor.clone();
        out.enqueue(one);
        out.note_attempt(&id);
        out.mark_bad(&id);

        assert!(!out.edit(&id, "   ", "desk-9"), "空正文不许存");
        assert!(out.edit(&id, "新正文", "desk-9"));
        let back = out.get(&id).unwrap();
        assert_eq!(back.text, "新正文");
        assert_ne!(back.anchor, old_anchor, "正文变了锚必须换");
        assert_eq!(back.anchor, "desk-9");
        assert_eq!(back.attempts, 0, "改过的从头再试");
        assert!(!out.is_bad(&id), "改过了就不再是坏条目");
        assert_eq!(out.editing(), None, "存完退出编辑");
        assert!(!out.edit("没这条", "x", "desk-10"), "找不到就是 false");
    }

    /// 撤回：整条删掉，正在编辑的也跟着收掉。
    #[test]
    fn 撤回删掉那一条() {
        let mut out = Outbox::default();
        let a = item(1, "甲", 100);
        let b = item(1, "乙", 200);
        let (ida, idb) = (a.id.clone(), b.id.clone());
        out.enqueue(a);
        out.enqueue(b);
        out.begin_edit(&ida);
        assert_eq!(out.editing(), Some(ida.as_str()));

        assert_eq!(out.remove(&ida).map(|i| i.text), Some("甲".into()));
        assert_eq!(out.editing(), None, "撤回正在编辑的那条 = 编辑态一起收");
        assert_eq!(out.len(), 1);
        assert!(out.get(&idb).is_some());
        assert!(out.remove("没这条").is_none());
    }

    /// 上限：条数超了从最老的丢；字节超了同样从最老的丢；一条自己就超限也得留着。
    #[test]
    fn 上限裁剪从最老的丢() {
        let mut out = Outbox::default();
        for i in 0..(MAX_ITEMS + 5) {
            out.enqueue(item(1, "x", 1_000 + i as u64));
        }
        assert_eq!(out.len(), MAX_ITEMS);
        assert_eq!(out.items()[0].created_at, 1_005, "最老的五条被挤掉");
        assert_eq!(
            out.items()[MAX_ITEMS - 1].created_at,
            1_000 + (MAX_ITEMS + 4) as u64,
            "最新的还在"
        );

        // 字节上限：每条 128 KB，256 KB 只装得下两条，第三条进来就丢最老的。
        let mut out = Outbox::default();
        let half: String = "a".repeat(MAX_BYTES / 2 + 1); // 每条就超一半
        out.enqueue(item(1, &half, 10));
        out.enqueue(item(1, &half, 20));
        out.enqueue(item(1, &half, 30));
        assert_eq!(out.len(), 1, "只剩最新那条：留最大的也不能丢话");
        assert_eq!(out.items()[0].created_at, 30);

        // 单独一条就超过字节上限：也留着（丢了就是丢用户的话）。
        let mut one = Outbox::default();
        one.enqueue(item(1, &"b".repeat(MAX_BYTES + 1), 1));
        assert_eq!(one.len(), 1);
    }

    /// flush 的判定：离线一条都不发；在线发 `created_at` 最小的；坏条目跳过。
    #[test]
    fn 离线不发_在线发最老的一条_坏条目跳过() {
        let mut out = Outbox::default();
        let a = item(1, "早", 100);
        let b = item(1, "晚", 200);
        let ida = a.id.clone();
        out.enqueue(a);
        out.enqueue(b);

        assert!(out.next_step("default", false).is_none(), "离线一条都不许发");
        assert_eq!(out.next_step("default", true).map(|i| i.text), Some("早".into()));

        // 早的那条成了坏条目（4xx）：跳过它发下一条，而不是把整队堵死。
        out.mark_bad(&ida);
        assert_eq!(out.next_step("default", true).map(|i| i.text), Some("晚".into()));
        assert!(out.next_step("default", true).is_some_and(|i| i.anchor == "desk-200-1"));

        // 全坏了 = 没得发，但也别把队列清了（用户还能编辑 / 撤回）。
        let second = out.items()[1].id.clone();
        out.mark_bad(&second);
        assert!(out.next_step("default", true).is_none());
        assert_eq!(out.len(), 2);
    }

    /// 当前库离线**不能饿死别的库**：默认库 `Link=Offline` 时，别的库的条目仍要能取出来发。
    /// 负向哨兵：回退成「`next_step(online)` 一个全局闸」，这条就会红。
    #[test]
    fn 当前库离线时别的库的条目照样发() {
        let mut out = Outbox::default();
        out.enqueue(item_in("work", 7, "工作库", 100));
        let job = out
            .next_step("default", false)
            .expect("别的库的条目不能被当前库离线饿死");
        assert_eq!((job.db.as_str(), job.text.as_str()), ("work", "工作库"));
        out.remove(&job.id);
        // 当前库自己的条目在离线时确实不发，回到在线才发。
        out.enqueue(item_in("default", 8, "默认库", 200));
        assert!(out.next_step("default", false).is_none(), "当前库离线，自己那条不发");
        assert_eq!(
            out.next_step("default", true).map(|i| i.text),
            Some("默认库".into())
        );
    }

    /// Desk#106：补发**跨库**一条一条来（`decisions.md` 的决定是「发所有库」），
    /// 每条带**自己入队时的库**。只发当前库会让别的库离线时排下的消息永远卡着。
    #[test]
    fn 补发跨库按最老一条_每条带自己的库() {
        let mut out = Outbox::default();
        out.enqueue(item_in("work", 7, "工作库", 100));
        // 同一条会话 id 在另一个库是另一条会话。
        out.enqueue(item_in("default", 7, "默认库", 200));

        let first = out.next_step("default", true).expect("在线就有得发");
        assert_eq!((first.db.as_str(), first.text.as_str()), ("work", "工作库"));
        out.remove(&first.id);

        let second = out.next_step("default", true).expect("另一库那条接着发");
        assert_eq!(
            (second.db.as_str(), second.text.as_str()),
            ("default", "默认库")
        );
        assert_eq!(second.session, 7, "同 id 不同库两条都要发出去");
        out.remove(&second.id);
        assert!(out.next_step("default", true).is_none(), "发完就收摊");
    }

    /// 发失败了留不留：网络 / 5xx / 429 留着等下回，4xx 标坏条目。
    #[test]
    fn 失败判定复用可重试那一套() {
        for status in [500, 502, 503, 504, 429] {
            assert_eq!(verdict(&engine(status)), Verdict::Later, "{status} 留着等");
        }
        for status in [400, 401, 404, 409, 422] {
            assert_eq!(verdict(&engine(status)), Verdict::Bad, "{status} 标坏");
        }
    }

    /// 重发不换锚：`note_attempt` 只加次数，锚一个字节都不许动。
    #[test]
    fn 重发复用同一个锚() {
        let mut out = Outbox::default();
        let one = item(1, "一句话", 100);
        let id = one.id.clone();
        let anchor = one.anchor.clone();
        out.enqueue(one);
        for _ in 0..5 {
            out.note_attempt(&id);
        }
        let back = out.get(&id).unwrap();
        assert_eq!(back.anchor, anchor, "只加次数，锚不许换");
        assert_eq!(back.attempts, 6);
    }

    /// 存盘 → 读回 → 再存盘：字节一模一样（原子写不能顺手改内容）。
    #[test]
    fn 再存一遍字节一样() {
        let path = tmp("again");
        let mut out = Outbox::default();
        out.enqueue(item(1, "甲", 100));
        out.enqueue(item(2, "乙", 200));
        out.save_to(&path).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();
        let back = Outbox::load_from(&path);
        back.save_to(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
    }

    #[test]
    fn 状态文案() {
        assert_eq!(status_text(true, 0), None, "空队列不占地方");
        assert_eq!(status_text(false, 0), None);
        assert_eq!(status_text(false, 3), Some("离线 · 已进发件箱 3".into()));
        assert_eq!(status_text(true, 3), Some("发件箱 3 条待发".into()));
    }

    #[test]
    fn 多久前() {
        let now = 1_700_000_000;
        assert_eq!(ago(now, now), "刚刚");
        assert_eq!(ago(now, now - 59), "刚刚");
        assert_eq!(ago(now, now - 60), "1 分钟前");
        assert_eq!(ago(now, now - 3599), "59 分钟前");
        assert_eq!(ago(now, now - 3600), "1 小时前");
        assert_eq!(ago(now, now - 86_399), "23 小时前");
        assert_eq!(ago(now, now - 86_400), "1 天前");
        assert_eq!(ago(now, now - 604_800), "1 周前");
        // 时钟往回跳（手改时间、NTP 校正）时不能出负数。
        assert_eq!(ago(now, now + 10), "刚刚");
    }

    #[test]
    fn 摘要压成一行且截断() {
        assert_eq!(summary("第一行\n第二行"), "第一行 第二行");
        let long = "字".repeat(80);
        let s = summary(&long);
        assert_eq!(s.chars().count(), 61, "60 字 + 一个省略号");
        assert!(s.ends_with('…'));
    }

    /// 条目身份证不撞：同一纳秒里连开两条也得不一样（撞了抽屉的行 id 就重了）。
    #[test]
    fn 条目身份证不撞() {
        let seen: std::collections::HashSet<String> = (0..2000).map(|_| super::new_id()).collect();
        assert_eq!(seen.len(), 2000);
    }

    #[test]
    fn 时钟读得回来() {
        assert!(crate::local_store::now_secs() > 1_600_000_000);
    }

    /// `Item::with_policy` 用当下时钟、次数从 0 起（第一次真正发出去才算一次尝试）。
    #[test]
    fn 新建条目() {
        let one = Item::with_policy("default", 7, "喂", "desk-1-1".into(), 42, BusyPolicy::Queue, AbortPolicy::Withdraw);
        assert_eq!(one.session, 7);
        assert_eq!(one.db, "default", "库维度落进条目");
        assert_eq!(one.created_at, 42);
        assert_eq!(one.attempts, 0);
        assert_eq!(one.chars(), 1);
        assert!(!one.id.is_empty());
    }

    /// **两库同 id 会话不串**（Desk#105）：同一个 session id 在两个库各存一条，
    /// 往返后 `db` 原样分清。
    #[test]
    fn 两库同id不串() {
        let path = tmp("two-dbs");
        let mut out = Outbox::default();
        out.enqueue(item_in("default", 5, "默认库的一条", 100));
        out.enqueue(item_in("work", 5, "工作库的一条", 200));
        out.save_to(&path).unwrap();

        let back = Outbox::load_from(&path);
        assert_eq!(back.len(), 2);
        let by_db: std::collections::HashMap<&str, &str> = back
            .items()
            .iter()
            .map(|i| (i.db.as_str(), i.text.as_str()))
            .collect();
        assert_eq!(by_db.get("default").copied(), Some("默认库的一条"));
        assert_eq!(by_db.get("work").copied(), Some("工作库的一条"));
    }

    /// **v2 → v3 迁移**：旧文件（无 `db`）读进来按 `default` 领养，写回升到 v3；
    /// 重跑幂等（不重复条目）。
    #[test]
    fn v2_旧文件按default领养并写回v3() {
        let path = tmp("v2migrate");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"v":2,"items":[
                {"id":"a","session":2,"text":"旧的一条","anchor":"desk-1-1","created_at":1,"attempts":0,"busy":"queue","abort":"withdraw"},
                {"id":"b","session":3,"text":"另一条旧的","anchor":"desk-3-3","created_at":2,"attempts":1}
            ]}"#,
        )
        .unwrap();

        let back = Outbox::load_from(&path);
        assert_eq!(back.len(), 2);
        for item in back.items() {
            assert_eq!(item.db, "default", "旧条目按 default 领养");
        }
        // 盘上已是 v3。
        let disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(disk["v"], 3);
        assert_eq!(disk["items"][0]["db"], "default");

        // 重跑幂等：条数不重复。
        let again = Outbox::load_from(&path);
        assert_eq!(again.len(), 2);
    }
}
