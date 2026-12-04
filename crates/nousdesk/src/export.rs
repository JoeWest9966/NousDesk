//! 会话导出 Markdown（票 #64 / demo 09-A：右键会话 →「导出 Markdown…」）。
//!
//! 纯客户端组装：`GET /v1/sessions/:id/entries` → 一份单文件 `.md`，落 `export_dir()`
//! （`~/下载` / `~/Downloads` / 家目录）。这一层只有**纯函数**（吃 `Session` + `&[Entry]`
//! 出字符串 / 文件名），不碰 HTTP、不碰 GPUI、不碰系统时钟 —— 单测直接钉字符串。
//! 取数与落盘在 `app.rs` 的 `export_markdown`。
//!
//! ## 两个视图（Desk-A6R2 / #94）
//!
//! [`Opts::view`] 是显式选择，**不可混称**：`View::Full`（默认，审计面）一条不丢，
//! 被 `contextExcluded` 的条目上标「已从模型上下文排除（审计 #N）」；`View::Active`
//! （未排除面）只导出没被条目级排除的条目，不写标注、不写审计行。文件头带视图名。
//! `Active` 的口径**只按条目级排除** —— reset / compaction 的上下文起点归目录灰段，
//! 不把第二个边界概念塞进导出（#94「不新增第二边界概念」）。所以它的名字是
//! 「仅未排除条目」，不叫「仅有效上下文」：reset 之前的整段原文**仍会**出现在这份
//! 导出里（评审 SP-2，`decisions.md` 记了为什么先这样）。
//!
//! ## 已知限制：思考块（先看这段再动这里）
//!
//! 客户端**今天手里没有 thinking 数据**：SSE 的 `ThinkingStart/ThinkingDelta` 在
//! `live.rs` 里被直接丢掉，历史里通常也没有 `pi.thinking` 条目（探索笔记 §5.2）。
//! 所以这里刻意**不提供「导出思考」的开关** —— 勾了没效果的复选框就是 bug
//! （AGENTS「按钮点下去没反应…都算 bug」）。只做这件事：历史里真出现了
//! `pi.thinking` 就折叠成 `<details>`，没有就一个字都不写。
//! 等内核把 thinking 落进 entries，再加开关、再把 `details` 的 `summary` 补上耗时。
//!
//! ## 为什么不复用 `md::chat_md`
//!
//! 那个是**渲染前**加工（剥壳 + 每行尾加两个空格做硬换行），进文件全是脏空白。
//! 导出只经过 [`md::strip_harness`]（剥 `<harness>…</harness>` 壳），正文原样是 markdown。

use std::path::PathBuf;

use nous_engine::types::{Entry, Session};

use crate::history::{self, Kind, classify, tool_fact};
use crate::md;
use crate::preview::plain;
use crate::session_nav::one_line;
use crate::templates::{export_dir, sanitize_file_name};

/// 导出视图（Desk-A6R2 / #94 判据 4）。**两种不可混称**：
///
/// 它们在文件头、内容、计数上都不同 —— 「完整历史」是审计面（一条不丢、
/// 被排除的标出来），「仅未排除条目」只留没被条目级排除的条目。
/// 不许偷偷过滤，也不许把前者当后者卖。
///
/// 名字按**实际口径**取：`Active` 不裁 reset / compaction 起点（那是目录灰段的事），
/// 所以它不能叫「仅有效上下文」（评审 SP-2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// 完整历史：所有公开 entry 都在，被排除的条目上标注「已从模型上下文排除」。
    Full,
    /// 仅未排除条目：`contextExcluded: true` 的条目不导出（它们还在库里，不是删了）。
    ///
    /// 口径只按**条目级排除**（`contextExcluded`）；reset / compaction 的上下文
    /// 起点是另一个边界概念，由目录的灰段表达（`session_nav::GrayCause`），
    /// 不在这里再编一套（#94 判据「不新增第二边界概念」）。因此 reset 之前的原文
    /// **仍会**导出 —— 名字说「未排除」，不说「模型真正看的全部」。
    Active,
}

impl View {
    /// 文件头里的那一句（视图之间**不许同名**）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "完整历史（标注排除）",
            Self::Active => "仅未排除条目",
        }
    }
}

/// 导出选项。**只放真有数据的开关**：时间戳客户端拿不到（`Entry` 没有时间字段，
/// 时刻只从 SSE snapshot 来），思考块也一样 —— 这两个不在这里画，见模块头。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opts {
    /// 工具输出（`pi.tool-result`）折叠进 `<details>`。
    pub tools: bool,
    /// 系统提示条（`pi.system`）保留成一行引用。
    pub system: bool,
    /// 哪个视图（#94 判据 4）。默认完整历史（审计面），`Active` 要显式要。
    pub view: View,
    /// 导出时刻，`YYYY-MM-DD HH:MM`。**由调用方给** —— 纯函数不许自己读系统时钟，
    /// 否则单测钉不住整份文件（[`Opts::now`] 是唯一读时钟的地方）。
    pub stamp: String,
}

impl Opts {
    /// 右键导出用的默认值：工具输出、系统提示条都要，时刻取现在。
    pub fn now() -> Self {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        Self::all(stamp)
    }

    /// 全开。测试用它钉字符串（时刻自己给）。视图 = 完整历史。
    pub fn all(stamp: impl Into<String>) -> Self {
        Self {
            tools: true,
            system: true,
            view: View::Full,
            stamp: stamp.into(),
        }
    }

    /// 「仅未排除条目」视图（工具 / 系统提示开关照旧全开）。
    ///
    /// 右键菜单的「导出范围」由 #92 / #95 定案后接入；数据层先把它做对。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "导出菜单的「仅未排除条目」入口由 #92/#95 接入")
    )]
    pub fn active_only(stamp: impl Into<String>) -> Self {
        Self {
            view: View::Active,
            ..Self::all(stamp)
        }
    }
}

/// 一会话的全部历史 → 一份 markdown 文档。
///
/// `entries` 必须**旧的在前**（就是 `Desktop::entries` 那个顺序）。引擎 `GET …/entries`
/// 是新的在前，调用方先翻正 —— 顺序不在这一层猜，单测才好钉。
///
/// 结构照 demo 09-A：标题 / 元信息引用块 / 每条消息一段。未知 `kind` 也照写不跳过
/// （协议是哑的，将来多一种条目不该让导出悄悄少东西）。
pub fn export_markdown(session: &Session, entries: &[Entry], opts: Opts) -> String {
    let mut blocks: Vec<String> = Vec::new();
    // 头部那条计数只数**真消息**：边界（判据 9）、审计记录、被排除的标注
    // 都不是消息，别让它们把「N 条消息」吹大。
    let mut messages = 0usize;

    // Desk-A10（#89）判据 10：分页 / SSE 重放重叠时同一个 durable entry 只导出一次，
    // 顺序照传进来的历史顺序（旧的在前），不按 kind 重排、不按到达顺序重排。
    for entry in &history::dedupe(entries) {
        let kind = classify(&entry.kind);
        if kind == Kind::Internal {
            // 判据 11：`pi.live` checkpoint / memo / signal / `pi.ext` 私有 state 是
            // 文档 / 任务 record，不是 entry —— 不许因为「未知 kind 全导出」漏成正文。
            continue;
        }
        // 判据 4：「仅未排除条目」只留没被条目级排除的条目。
        // 排除 = 不画，但**不是删除**（条目还在库里，restore 就回来）。
        if opts.view == View::Active && entry.context_excluded() {
            continue;
        }
        // 壳是给模型看的，文件里不要。
        let text = md::strip_harness(entry.text.as_deref().unwrap_or(""));
        // 上下文边界**先判**（空正文跳过那条不能把边界一起吞掉 ——
        // 无交接说明的 reset / 空摘要的 compaction 正文就是空的）。
        if kind == Kind::Reset {
            blocks.push(reset_boundary(&text));
            continue;
        }
        if kind == Kind::Compaction {
            blocks.push(compaction_boundary(&text));
            continue;
        }
        // 审计记录：完整历史里留一行（它是条目为什么灰的出处）；仅未排除条目里
        // 它不是模型取材的一部分，不写。
        if kind == Kind::ContextEdit {
            if opts.view == View::Full {
                blocks.push(context_edit_note(entry));
            }
            continue;
        }
        if text.trim().is_empty() {
            // 空正文（空回复、被过滤的条目）没有导出价值。
            continue;
        }
        // #94 判据 4：完整历史里给被排除的条目一条标注（在正文块之前），
        // 读的人能分清「不在上下文里」与「被删了」。
        let note = entry
            .context_excluded()
            .then(|| excluded_note(entry));
        let mut push = |block: String| {
            if let Some(note) = &note {
                blocks.push(note.clone());
            }
            blocks.push(block);
            messages += 1;
        };
        match kind {
            // 思考：今天基本不会出现。出现了就折叠，不占版面。
            Kind::Unknown if entry.kind == "pi.thinking" => {
                push(details("💭 思考", &text))
            }
            Kind::Tool => {
                if opts.tools {
                    let fact = tool_fact(entry);
                    let name = fact
                        .as_ref()
                        .and_then(|fact| fact.name.as_deref())
                        .filter(|name| !name.is_empty());
                    let nested = fact.as_ref().is_some_and(|fact| fact.nested);
                    let error = fact.as_ref().is_some_and(|fact| fact.is_error);
                    let head = match (name, nested, error) {
                        (Some(name), true, true) => format!("🔧 {name}（嵌套）· 失败"),
                        (Some(name), true, false) => format!("🔧 {name}（嵌套）"),
                        (Some(name), false, true) => format!("🔧 {name} · 失败"),
                        (Some(name), false, false) => format!("🔧 {name}"),
                        (None, _, true) => "🔧 工具输出 · 失败".into(),
                        (None, _, false) => "🔧 工具输出".into(),
                    };
                    let summary = short(&plain(&text), 60);
                    push(details(&format!("{head} · {summary}"), &fenced_code(&text)));
                }
            }
            Kind::System => {
                if opts.system {
                    push(format!("> 系统：{}", short(&one_line(&plain(&text)), 160)));
                }
            }
            Kind::User | Kind::Assistant | Kind::Unknown => {
                push(format!("**{}：** {}", who(&entry.kind), text))
            }
            Kind::Reset | Kind::Compaction | Kind::Internal | Kind::ContextEdit => {
                unreachable!()
            }
        }
    }

    let mut head = format!(
        "# {}\n\n> 由 NousDesk 导出于 {} · {} 条消息 · {}\n> 会话 #{}",
        title(session),
        opts.stamp.trim(),
        messages,
        opts.view.label(),
        session.id
    );
    if let Some(model) = session
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        head.push_str(&format!(" · 模型 {model}"));
    }

    if blocks.is_empty() {
        return format!("{head}\n\n（这条会话还没有可导出的消息）\n");
    }
    format!("{head}\n\n{}\n", blocks.join("\n\n"))
}

/// 落盘路径：`<export_dir()>/<会话名>-<日期>.md`。
///
/// 文件名按 [`sanitize_file_name`] 洗过（会话名里合法带 `/`、`:`），日期从
/// `stamp` 的日期段取。同一天再导一次就**覆盖**同一份 —— 同一条会话不该在下载目录里
/// 长出一串 `-1`、`-2`。
pub fn export_path(name: &str, stamp: &str) -> PathBuf {
    export_dir().join(file_name(name, stamp))
}

/// 文件名本体（纯函数，可测）：`周报整理-2026-11-30.md`。
pub fn file_name(name: &str, stamp: &str) -> String {
    let raw = name.trim();
    let raw = if raw.is_empty() { "会话" } else { raw };
    let date = stamp.split_whitespace().next().unwrap_or("").trim();
    let date = if date.is_empty() { "未标日期" } else { date };
    format!("{}-{}.md", sanitize_file_name(raw), date)
}

/// 文档标题：会话名去掉多余空白；没名字就退回 id（不留一个空标题）。
fn title(session: &Session) -> String {
    let name = session.name.trim();
    if name.is_empty() {
        format!("会话 #{}", session.id)
    } else {
        name.to_string()
    }
}

/// 被排除条目的标注（完整历史视图）。**说三件事**：不在模型上下文里、审计出处、
/// 条目还在（能恢复）—— 别让人读成「被删了」。
fn excluded_note(entry: &Entry) -> String {
    match entry.context_excluded_by() {
        Some(by) => format!("> ⚠ 已从模型上下文排除（审计 #{by}）—— 条目仍在历史里，可恢复。"),
        None => "> ⚠ 已从模型上下文排除 —— 条目仍在历史里，可恢复。".into(),
    }
}

/// `pi.context-edit` 在完整历史里的一行。`edits` 不在这条投影里（`/v1/entries` 的
/// `items[]` 不带），所以**不编它做了什么**：只给出审计 entry id，让读者对上
/// 目标条目上的 `审计 #N`。
fn context_edit_note(entry: &Entry) -> String {
    match entry.id.as_i64() {
        Some(id) => format!("> 上下文编辑 #{id}（审计记录，不是消息）"),
        None => "> 上下文编辑（审计记录，不是消息）".into(),
    }
}

/// 消息前面的称呼。`pi.user` / `pi.assistant` 翻成人话，其余（`pi.system` 之类
/// 掉到这里的未知 kind）原样用协议里的 kind —— 不编名字。
fn who(kind: &str) -> &str {
    match kind {
        "pi.user" => "我",
        "pi.assistant" => "assistant",
        _ => kind,
    }
}

/// 折叠块。`body` 自己可以带围栏 / 段落。
fn details(summary: &str, body: &str) -> String {
    format!("<details>\n<summary>{summary}</summary>\n\n{body}\n\n</details>")
}

/// `pi.reset` entry → 上下文边界（Desk-A6 / #85）：分隔线 + 标记 + 交接说明引用。
///
/// 不是用户气泡、不是 assistant 回答 —— 旧 entry 原样保留在导出里（可查看 /
/// fork / 导出），模型从这条起看新上下文。交接说明是引擎写进 entry 正文的原文，
/// Desk 不自己拼摘要。
fn reset_boundary(text: &str) -> String {
    let mut out = String::from("---\n\n**── 新上下文 ──**\n");
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        out.push_str(&format!("\n> 交接说明：{trimmed}\n"));
    }
    out
}

/// `pi.compaction` entry → 压缩边界（Desk-A7 / #86 + Desk-A10 / #89）。
///
/// 摘要 entry 不是用户气泡、也不是 assistant 回答：模型从这条起看见摘要，旧 entry
/// 仍在库里（可查看 / fork / 导出）。摘要正文是引擎原文（带 `<summary>` 壳），
/// 这里只剥壳，不改写、不自己重述。
fn compaction_boundary(text: &str) -> String {
    let mut out = String::from("---\n\n**── 上下文已压缩 ──**\n");
    let summary = text.replace("<summary>", " ").replace("</summary>", " ");
    let summary = one_line(&plain(&summary));
    if !summary.is_empty() {
        out.push_str(&format!("\n> 摘要：{}\n", short(&summary, 240)));
    }
    out
}

/// 前 `n` 个字 + 省略号（`<summary>` 那一行不能整段塞进去）。
fn short(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// 包成代码块（围栏比内容里最长的那串反引号还长）。工具输出、代码都靠它保空白。
///
/// 从 `app.rs` 搬过来的（那边只剩调用点）：导出工具输出正是要它，而 export 不该
/// 反过来依赖 `app`（`app` 是视图，这一层要能单独测）。
pub(crate) fn fenced_code(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!(
        "{fence}
{text}
{fence}"
    )
}

#[cfg(test)]
mod tests {
    // 别写 `use super::*;` —— 这里没有 gpui_kit，但跟 `session_nav` / `archive_menu`
    // 保持一个写法，免得以后加了 UI 依赖在这里撞宏展开。
    use super::{Opts, export_markdown, fenced_code, file_name};

    use nous_engine::types::{Entry, Session};

    /// 一条会话的最小形状，跟引擎的真 JSON 同形（全字段都给，缺了就是解析炸）。
    fn sess(name: &str, model: Option<&str>) -> Session {
        serde_json::from_value(serde_json::json!({
            "id": 302,
            "name": name,
            "parent": null,
            "owner": null,
            "model": model,
            "thinkingLevel": null,
            "thinkingLevels": [],
            "skills": [],
            "template": null,
            "readOnly": false,
            "cwd": null,
            "machine": null,
            "busy": null,
            "updatedAt": null,
            "last": null,
        }))
        .expect("会话 JSON 要能解析")
    }

    /// 测试里每条 entry 要有**唯一 durable id**（导出按 id 去重；都写 1 会把
    /// 不同消息当成同一份提交的重放）。
    fn next_id() -> i64 {
        use std::sync::atomic::{AtomicI64, Ordering};
        static NEXT: AtomicI64 = AtomicI64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn entry_with_id(id: i64, kind: &str, text: &str) -> Entry {
        Entry {
            id: serde_json::json!(id),
            kind: kind.into(),
            text: Some(text.into()),
            parent: None,
            extra: Default::default(),
        }
    }

    fn entry(kind: &str, text: &str) -> Entry {
        entry_with_id(next_id(), kind, text)
    }

    fn opts() -> Opts {
        Opts::all("2026-11-30 14:02")
    }

    /// 09-A 的主干：标题 + 元信息 + 每条消息，一条不多一条不少。
    #[test]
    fn 导出结构是标题_元信息_每条消息() {
        let s = sess("周报整理", Some("volc-ark/deepseek-v3"));
        let entries = vec![
            entry("pi.user", "把这三天的 git log 整理成周报"),
            entry("pi.assistant", "好的，按项目分组整理完毕。"),
        ];
        assert_eq!(
            export_markdown(&s, &entries, opts()),
            "# 周报整理

> 由 NousDesk 导出于 2026-11-30 14:02 · 2 条消息 · 完整历史（标注排除）
> 会话 #302 · 模型 volc-ark/deepseek-v3

**我：** 把这三天的 git log 整理成周报

**assistant：** 好的，按项目分组整理完毕。
"
        );
    }

    /// 没有模型就少一段元信息 —— 不写「模型 未知」那种编出来的话。
    #[test]
    fn 没模型就不写模型那一段() {
        let s = sess("无模型", None);
        let doc = export_markdown(&s, &[entry("pi.user", "嗨")], opts());
        assert_eq!(
            doc,
            "# 无模型

> 由 NousDesk 导出于 2026-11-30 14:02 · 1 条消息 · 完整历史（标注排除）
> 会话 #302

**我：** 嗨
"
        );
    }

    /// Desk-A6（#85）判据 9：reset 不是用户气泡、handoff 不是 assistant 回答 ——
    /// 导出里画成**上下文边界**（分隔线 + 交接说明引用），旧 entry 原样保留在下方
    /// （可查看 / fork / 导出）。无交接说明的 reset 只画边界标记。
    #[test]
    fn reset_画成上下文边界不是气泡() {
        let s = sess("边界", None);
        let entries = vec![
            entry("pi.user", "第一段对话"),
            entry("pi.assistant", "第一段回答"),
            entry("pi.reset", "handoff: 继续做 Phase 2"),
            entry("pi.user", "新上下文第一句"),
        ];
        let doc = export_markdown(&s, &entries, opts());
        assert!(
            doc.contains("**── 新上下文 ──**"),
            "reset 画成边界标记，不是气泡：{doc}"
        );
        assert!(
            doc.contains("> 交接说明：handoff: 继续做 Phase 2"),
            "handoff 文本保留成引用：{doc}"
        );
        assert!(
            !doc.contains("**pi.reset：**"),
            "不画成普通 kind 气泡：{doc}"
        );
        assert!(
            !doc.contains("**我：** handoff"),
            "handoff 不是用户气泡：{doc}"
        );
        // 旧 entry 仍在、顺序不变（导出能表达边界）。
        assert!(doc.find("第一段对话").unwrap() < doc.find("新上下文第一句").unwrap());
        assert!(doc.find("第一段对话").unwrap() < doc.find("── 新上下文 ──").unwrap());
    }

    /// 无交接说明的 reset（`handoff: None` = 从零开始）：正文为空也要画边界 ——
    /// 空正文跳过（坑.md 7）不能把边界一起吞掉。
    #[test]
    fn 无交接说明的_reset_也画边界() {
        let s = sess("从零", None);
        let entries = vec![entry("pi.user", "旧对话"), entry("pi.reset", "")];
        let doc = export_markdown(&s, &entries, opts());
        assert!(doc.contains("**── 新上下文 ──**"), "{doc}");
        assert!(!doc.contains("交接说明"), "没给交接说明就不编一段：{doc}");
        assert!(doc.contains("**我：** 旧对话"), "旧 entry 保留：{doc}");
    }

    /// 一条消息都没有：只留头 + 一句说明，不产出空文件。
    #[test]
    fn 空会话写一句说明() {
        let s = sess("空的", None);
        assert_eq!(
            export_markdown(&s, &[], opts()),
            "# 空的

> 由 NousDesk 导出于 2026-11-30 14:02 · 0 条消息 · 完整历史（标注排除）
> 会话 #302

（这条会话还没有可导出的消息）
"
        );
    }

    /// 顺序不重排：传进来什么样，文件里就什么样（调用方负责把引擎的反序翻正）。
    #[test]
    fn 顺序照传进来的走() {
        let s = sess("顺序", None);
        let doc = export_markdown(
            &s,
            &[entry("pi.user", "第一句"), entry("pi.assistant", "第二句")],
            opts(),
        );
        let first = doc.find("第一句").expect("第一句要有");
        let second = doc.find("第二句").expect("第二句要有");
        assert!(first < second, "导出不许自己再翻一次顺序");
    }

    /// 工具输出折叠进 `<details>`，正文包进围栏（空白原样保住）。
    #[test]
    fn 工具输出折叠成详细块() {
        let s = sess("工具", None);
        let doc = export_markdown(
            &s,
            &[entry("pi.tool-result", "[error] 找不到分支\n第二行")],
            opts(),
        );
        assert!(doc.contains(
            "<details>
<summary>🔧 工具输出 · [error] 找不到分支 第二行</summary>"
        ));
        assert!(doc.contains("````") || doc.contains("```"), "工具输出要包围栏");
        assert!(doc.contains("第二行"), "多行正文要原样进围栏");
    }

    /// 关掉工具摘要：那一条整块不写（不是留个空壳）。
    #[test]
    fn 关掉工具就不写工具块() {
        let s = sess("工具", None);
        let mut o = opts();
        o.tools = false;
        let doc = export_markdown(&s, &[entry("pi.tool-result", "git log")], o);
        assert!(!doc.contains("<details>"), "关掉了就不许出现折叠块");
        assert!(!doc.contains("git log"));
    }

    /// 思考块：有数据才折叠，没数据**一个字都不写**（今天客户端拿不到 thinking）。
    #[test]
    fn 思考条目折叠_没有就什么都不写() {
        let s = sess("思考", None);
        let with = export_markdown(&s, &[entry("pi.thinking", "先扫两个仓库的 log")], opts());
        assert!(with.contains("<summary>💭 思考</summary>"));
        assert!(with.contains("先扫两个仓库的 log"));

        let without = export_markdown(&s, &[entry("pi.user", "嗨")], opts());
        assert!(!without.contains("💭"), "没有思考数据就什么都不写");
        assert!(!without.contains("<details>"));
    }

    /// 系统提示条按开关走；关掉就整条不写。
    #[test]
    fn 系统提示条按开关() {
        let s = sess("系统", None);
        let entries = [entry("pi.system", "## 你是一个助手\n- 少说话")];
        let on = export_markdown(&s, &entries, opts());
        assert_eq!(
            on,
            "# 系统

> 由 NousDesk 导出于 2026-11-30 14:02 · 1 条消息 · 完整历史（标注排除）
> 会话 #302

> 系统：你是一个助手 少说话
"
        );

        let mut o = opts();
        o.system = false;
        assert!(!export_markdown(&s, &entries, o).contains("系统："));
    }

    /// `<harness>…</harness>` 壳剥掉（工具输出大量带壳），正文里不留标签。
    #[test]
    fn harness_壳被剥掉() {
        let s = sess("剥壳", None);
        let doc = export_markdown(
            &s,
            &[entry("pi.assistant", "<harness>\n真的回答\n</harness>")],
            opts(),
        );
        assert!(doc.contains("**assistant：** 真的回答"));
        assert!(!doc.contains("<harness>"));
    }

    /// 空正文跳过；未知 kind 照写不崩（协议是哑的，多一种条目不许让导出少东西）。
    #[test]
    fn 空正文跳过_未知_kind_照写() {
        let s = sess("杂项", None);
        let entries = vec![
            entry("pi.assistant", "   "),
            entry("pi.future-kind", "以后才有的条目"),
        ];
        let doc = export_markdown(&s, &entries, opts());
        assert!(doc.contains("· 1 条消息"), "空正文不算一条：{doc}");
        assert!(doc.contains("**pi.future-kind：** 以后才有的条目"));
    }

    /// 没名字的会话不许在文件里留一个空标题。
    #[test]
    fn 没名字的会话标题退回_id() {
        let s = sess("   ", None);
        assert!(export_markdown(&s, &[], opts()).starts_with("# 会话 #302\n"));
    }

    /// 文件名：会话名 + 日期，路径分隔符那些洗成 `-`。
    #[test]
    fn 文件名是会话名加日期() {
        assert_eq!(
            file_name("周报整理", "2026-11-30 14:02"),
            "周报整理-2026-11-30.md"
        );
        assert_eq!(
            file_name("写作/周报", "2026-11-30 14:02"),
            "写作-周报-2026-11-30.md"
        );
        // 名字是空的（或只剩空白）：退回一个能用的名字，别产出 `-2026-11-30.md`
        assert_eq!(file_name("  ", "2026-11-30 14:02"), "会话-2026-11-30.md");
        // 时刻里没有日期段：不产出 `-` 结尾的怪名字
        assert_eq!(file_name("周报整理", ""), "周报整理-未标日期.md");
    }

    fn tool_entry(call: &str, name: &str, error: bool, text: &str) -> Entry {
        Entry {
            id: serde_json::json!(next_id()),
            kind: "pi.tool-result".into(),
            text: Some(text.into()),
            parent: None,
            extra: std::collections::HashMap::from([(
                "model".into(),
                serde_json::json!([{
                    "role": "toolResult",
                    "toolCallId": call,
                    "toolName": name,
                    "isError": error
                }]),
            )]),
        }
    }

    /// Desk-A10（#89）判据 10：多 assistant 顺序不变；工具 / 嵌套结果有可读形态；
    /// reset / compaction 是边界不是气泡。
    #[test]
    fn 多回答与工具和边界顺序一致() {
        let s = sess("顺序", None);
        let entries = vec![
            entry("pi.user", "做两件事"),
            entry("pi.assistant", "第一段回答"),
            tool_entry("call-1/a", "search", false, "find x"),
            tool_entry("call-1", "script", true, "boom"),
            entry("pi.compaction", "<summary>旧上下文摘要</summary>"),
            entry("pi.assistant", "第二段回答"),
        ];
        let doc = export_markdown(&s, &entries, opts());
        let order = [
            "做两件事",
            "第一段回答",
            "🔧 search（嵌套）",
            "🔧 script · 失败",
            "**── 上下文已压缩 ──**",
            "第二段回答",
        ];
        let mut last = 0;
        for needle in order {
            let at = doc
                .find(needle)
                .unwrap_or_else(|| panic!("少了 {needle}：{doc}"));
            assert!(at >= last, "{needle} 顺序乱了：{doc}");
            last = at;
        }
        assert!(doc.contains("> 摘要：旧上下文摘要"), "{doc}");
        assert!(!doc.contains("**pi.compaction：**"), "摘要不冒充消息：{doc}");
        assert!(doc.contains("· 5 条消息"), "边界不算消息：{doc}");
    }

    /// 判据 11：内部文档 / 任务 record 不进导出（哪怕 kind 不认识也不当公开 entry）。
    #[test]
    fn 内部_record_不进导出() {
        let s = sess("内部", None);
        let entries = vec![
            entry("pi.user", "真的问题"),
            entry("pi.live", "{\"checkpoint\":{\"phase\":\"tools\"}}"),
            entry("pi.memo", "signal payload secret"),
            entry("pi.usage", "{\"models\":{}}"),
            entry("pi.ext", "{\"private\":true}"),
        ];
        let doc = export_markdown(&s, &entries, opts());
        assert!(doc.contains("真的问题"));
        for secret in ["checkpoint", "signal payload", "private", "pi.live", "pi.memo"] {
            assert!(!doc.contains(secret), "内部 record 泄漏：{secret}\n{doc}");
        }
        assert!(doc.contains("· 1 条消息"), "{doc}");
    }

    /// 未知公开 kind 仍然原样保留（协议是哑的，不能静默丢）。
    #[test]
    fn 未知公开_entry_不丢() {
        let s = sess("未来", None);
        let doc = export_markdown(&s, &[entry("pi.future", "以后才有的条目")], opts());
        assert!(doc.contains("**pi.future：** 以后才有的条目"), "{doc}");
    }

    /// 同一 durable entry 重放 / 分页重叠：导出里只出现一次。
    #[test]
    fn 导出按_entry_id_去重() {
        let s = sess("去重", None);
        let entries = vec![
            entry_with_id(77, "pi.user", "同一句"),
            entry_with_id(77, "pi.user", "同一句"),
        ];
        let doc = export_markdown(&s, &entries, opts());
        assert_eq!(doc.matches("同一句").count(), 1, "{doc}");
        assert!(doc.contains("· 1 条消息"), "{doc}");
    }

    /// 一条被排除的目标（引擎投影形状：`contextExcluded` + 谁排除的）。
    fn excluded(id: i64, kind: &str, text: &str, by: i64) -> Entry {
        let mut entry = entry_with_id(id, kind, text);
        entry
            .extra
            .insert("contextExcluded".into(), serde_json::Value::Bool(true));
        entry
            .extra
            .insert("contextExcludedBy".into(), serde_json::json!(by));
        entry
    }

    /// `pi.context-edit` 的投影：正文空、没有 `edits`（`/v1/entries` 的 items 形状）。
    fn audit(id: i64) -> Entry {
        entry_with_id(id, "pi.context-edit", "")
    }

    /// Desk-A6R2（#94）判据 4：完整历史是**审计面** —— 被排除的条目照常导出（原文
    /// 还在），但标清「已从模型上下文排除」与审计出处，读的人不会以为被删了。
    #[test]
    fn 完整历史保留排除条目并标注() {
        let s = sess("排除", None);
        let entries = vec![
            entry_with_id(10, "pi.user", "问"),
            excluded(11, "pi.assistant", "这条被排除了", 12),
            audit(12),
        ];
        let doc = export_markdown(&s, &entries, opts());
        assert!(doc.contains("完整历史（标注排除）"), "{doc}");
        assert!(doc.contains("**assistant：** 这条被排除了"), "原文不许丢：{doc}");
        assert!(
            doc.contains("⚠ 已从模型上下文排除（审计 #12）"),
            "标注要带审计出处：{doc}"
        );
        assert!(
            doc.contains("上下文编辑 #12（审计记录，不是消息）"),
            "审计记录在完整历史里留一行：{doc}"
        );
        assert!(doc.contains("· 2 条消息"), "审计记录不算消息：{doc}");
    }

    /// 判据 4：「仅未排除条目」只留没被条目级排除的条目；排除的正文与审计记录都不写。
    #[test]
    fn 仅未排除条目剔除排除条目() {
        let s = sess("有效", None);
        let entries = vec![
            entry_with_id(10, "pi.user", "问"),
            excluded(11, "pi.assistant", "这条被排除了", 12),
            audit(12),
        ];
        let doc = export_markdown(&s, &entries, Opts::active_only("2026-11-30 14:02"));
        assert!(doc.contains("仅未排除条目"), "{doc}");
        assert!(doc.contains("**我：** 问"), "上下文里的照常导出：{doc}");
        assert!(!doc.contains("这条被排除了"), "排除的条目不许混进来：{doc}");
        assert!(!doc.contains("⚠"), "仅未排除条目里没有「标注排除」这回事：{doc}");
        assert!(!doc.contains("上下文编辑"), "审计记录不是取材：{doc}");
        assert!(doc.contains("· 1 条消息"), "{doc}");
    }

    /// 判据 4：两种视图**不可混称** —— 同一份历史，文件头的视图名互斥，
    /// 内容也各自说自己的话。
    #[test]
    fn 两种视图标题不混称() {
        let s = sess("两视图", None);
        let entries = vec![
            entry_with_id(10, "pi.user", "问"),
            excluded(11, "pi.assistant", "被排除的答", 12),
            audit(12),
        ];
        let full = export_markdown(&s, &entries, opts());
        let active = export_markdown(&s, &entries, Opts::active_only("2026-11-30 14:02"));
        assert!(full.contains("完整历史（标注排除）"));
        assert!(!full.contains("仅未排除条目"), "完整历史不许自称仅未排除条目");
        assert!(active.contains("仅未排除条目"));
        assert!(!active.contains("完整历史"), "仅未排除条目不许自称完整历史");
        assert_ne!(full, active);
    }

    /// 判据：restore 之后（`contextExcluded: false`）两种视图回到同一份内容 ——
    /// 灰态是投影，不是客户端记的账。
    #[test]
    fn restore_后两种视图内容一致() {
        let s = sess("恢复", None);
        let mut restored = entry_with_id(11, "pi.assistant", "答");
        restored
            .extra
            .insert("contextExcluded".into(), serde_json::Value::Bool(false));
        restored
            .extra
            .insert("contextExcludedBy".into(), serde_json::Value::Null);
        let entries = vec![entry_with_id(10, "pi.user", "问"), restored];
        let full = export_markdown(&s, &entries, opts());
        let active = export_markdown(&s, &entries, Opts::active_only("2026-11-30 14:02"));
        assert!(!full.contains("⚠"), "没排除就别标：{full}");
        assert!(full.contains("**assistant：** 答"));
        assert!(active.contains("**assistant：** 答"));
        // 两份只差文件头那一行视图名（其余逐字相同）。
        assert_eq!(
            full.replace("完整历史（标注排除）", "仅未排除条目"),
            active
        );
    }

    /// 围栏跟着内容变长（从 app.rs 搬过来：工具输出正文里本身有 ``` 也不能被切断）。
    #[test]
    fn 代码围栏跟着内容变长() {
        assert_eq!(
            fenced_code("ls"),
            "```
ls
```"
        );
        assert_eq!(
            fenced_code(
                "```
x"
            ),
            "````
```
x
````"
        );
    }
}
