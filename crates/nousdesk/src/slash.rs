//! 输入区的 `/` 技能命令 —— 纯逻辑 + 面板渲染。
//!
//! ## 为什么这不是 pi CLI 那个 `/skill:name`
//!
//! 读过 pi CLI 的源码（`pi-coding-agent/dist/core/agent-session.js` 的
//! `_expandSkillCommand`）：它的 `/skill:name` 是**纯文本宏**，把 SKILL.md 全文 inline
//! 塞进这一条 user message，发完就完，不改任何状态 —— 只对下一条消息生效。
//!
//! Nous 不是这套。Nous 内核里 skill 是名牌 `skill:<名>`，也就是一个 extension；
//! `POST /v1/sessions/:id/config {skills:{add:[],remove:[]}}` 走
//! `conversation.configure({extensions})` 把选择**持久写进会话的 AgentState**，
//! 从这一轮起往后每轮都带，直到再改。（`skills` 是**相对改法**，不是完整数组 —— 见
//! [`relative_change`]；发数组会被引擎静默跳过，#77。）
//! 所以这里的 `/` 照搬的只是**交互**（打 `/` 弹面板、过滤、↑↓、↵ 选中），
//! 落地语义是「给这个会话挂上 / 卸下一个技能」。
//!
//! ## 这一层不管什么
//!
//! - 不碰 HTTP（`client.rs` 才发请求）。
//! - 不存输入框内容（query 从 `TextareaState::value()` 现读，只有一份真相）。
//! - 不存技能清单（`Desktop.skills` 是 `GET /v1/skills` 的结果，这里只读）。
//!
//! 这里只管**纯逻辑**：命令态的切法、过滤、相对改法，以及「在途 / 写失败」两位
//! 状态。面板长什么样（命令 + 技能一条清单、光标、↑↓/Tab/↵）归 `commands.rs`。
//!
//! `t()` 那套主题接线留在 `commands.rs`：这一层一个颜色都不画。

use nous_engine::types::{RelativeChange, Skill};

/// 命令态的判断，和 query 的切法。
///
/// 规矩：**整段文本以 `/` 开头，且后面一个空白都没有**，才算在打技能命令。
/// （`/compact status` 这种带空格的内置命令由 [`crate::commands::query`] 接管 ——
/// 技能名里不允许空格，所以这里不必放宽。）
/// - `/` → `Some("")`：空 query，列出全部技能。
/// - `/deep` → `Some("deep")`
/// - `/deep-dive 帮我查一下` → `None`：一旦打了空格就退出命令态，这段当普通消息。
///
/// 为什么不学 pi CLI 收参数（`args`）：Nous 的 `/` 是改会话配置、不是拼一条消息，
/// 拼出来的参数无处可去；而「写了一半才发现想发一句以 / 开头的话」必须留得出路。
/// 面板在打到空格那一刻消失，就是给用户的反馈。
pub fn command(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// 面板里能选的技能。
///
/// 两条过滤跟新对话盘面（`board.rs::skill_list`）完全一致，别自己另立一套：
/// - `loadable()`：`load.state != "ok"` 的技能加载不出来，挂上也是死的。
/// - `!hidden`：`hidden` = `disable-model-invocation`。Nous-extend 的 `render()` 里
///   也把 hidden 从 `<available_skills>` 剔掉了，所以挂上它模型根本看不见 ——
///   让用户勾一个不会有反应的东西是骗人。
///
/// query 同时匹配名字和描述，大小写不敏感；结果按名字排，顺序稳定才能用 ↑↓。
pub fn matches(skills: &[Skill], query: &str) -> Vec<Skill> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<Skill> = skills
        .iter()
        .filter(|s| s.loadable() && !s.hidden)
        .filter(|s| {
            q.is_empty()
                || s.name.to_lowercase().contains(&q)
                || s.description
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&q)
        })
        .cloned()
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 点一项 = 挂上 / 卸下。返回**完整目标数组**（只给面板画勾、算目标态用；
/// 发给引擎的是 [`toggle_change`] 的相对改法，不是这个数组）。
///
/// 为什么是切换而不是「只留这一个」：会话的 `skills` 本来就是集合，新建会话那个
/// 盘面也是多选。要只留一个，先点掉别的就行。
pub fn toggle(current: &[String], name: &str) -> Vec<String> {
    let had = current.iter().any(|s| s == name);
    let mut out: Vec<String> = current
        .iter()
        .filter(|s| s.as_str() != name)
        .cloned()
        .collect();
    if !had {
        out.push(name.to_string());
    }
    out.sort();
    out.dedup();
    out
}

/// 把 `next` 相对 `current` 的差集算成引擎要的**相对改法**。
///
/// `add` = `next` 有、`current` 没有；`remove` = `current` 有、`next` 没有。
/// 引擎只认 `{add:[], remove:[]}` 对象 —— 发完整数组会被 `filter(is_object)` 静默跳过
/// （回包原样、界面弹回，`#77`）。相对改法是**调用方的活**。
pub fn relative_change(current: &[String], next: &[String]) -> RelativeChange {
    let add = next
        .iter()
        .filter(|s| !current.contains(s))
        .cloned()
        .collect();
    let remove = current
        .iter()
        .filter(|s| !next.contains(s))
        .cloned()
        .collect();
    RelativeChange { add, remove }
}

/// 点一项 = 挂上 / 卸下，返回可直接发出去的**相对改法**。
pub fn toggle_change(current: &[String], name: &str) -> RelativeChange {
    relative_change(current, &toggle(current, name))
}

/// 技能那一半的两位纯 UI 状态。**光标与「Esc 收起」归 [`crate::commands::Palette`]**：
/// 面板是一条清单（命令 + 技能），光标只能有一个。
#[derive(Default)]
pub struct Slash {
    /// 有 config 请求在途：面板显示「应用中…」，并挡住连点。
    pub busy: bool,
    /// 写失败的一句话。挂在输入框上方，不占 `turn_error`（那是「这一轮生成失败」）。
    pub error: Option<String>,
}

impl Slash {
    /// 输入框内容变了 / 面板重算：把那句写失败的话丢掉（新一次输入不带旧错）。
    pub fn reset(&mut self) {
        self.error = None;
    }
}

#[cfg(test)]
mod tests {
    // 精确导入，不用 `use super::*`：父模块顶上那句 `use gpui_kit::*` 会把
    // GPUI 的同名 `#[test]` 属性宏带进来，遮蔽 Rust 内置的 `#[test]` ——
    // 症状是「recursion limit reached while expanding #[test]」。
    use super::{Slash, command, matches, relative_change, toggle, toggle_change};
    use nous_engine::types::Skill;
    use serde_json::json;

    fn skill(name: &str, desc: &str, hidden: bool, load: &str) -> Skill {
        serde_json::from_value(json!({
            "name": name,
            "description": desc,
            "hidden": hidden,
            "dir": "/x",
            "file": "/x/SKILL.md",
            "load": { "state": load },
        }))
        .unwrap()
    }

    #[test]
    fn 命令态只在纯_token时成立() {
        assert_eq!(command("/"), Some(""));
        assert_eq!(command("/deep"), Some("deep"));
        assert_eq!(command("/Deep-Dive"), Some("Deep-Dive"));
        assert_eq!(command(""), None);
        assert_eq!(command("你好 /deep"), None);
        assert_eq!(command("/deep 帮我查"), None);
        assert_eq!(command("/deep\n换行"), None);
        assert_eq!(command("/深 挖"), None);
    }

    #[test]
    fn 过滤_大小写_描述_和不可用的() {
        let all = vec![
            skill("deep-dive", "深挖一个技术问题", false, "ok"),
            skill("weekly-report", "写周报", false, "ok"),
            skill("ask-matt", "路由到别的技能", true, "ok"), // hidden，别让人勾
            skill("broken", "坏了的", false, "error"),       // load 不是 ok
        ];
        assert_eq!(
            matches(&all, "")
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["deep-dive", "weekly-report"]
        );
        assert_eq!(
            matches(&all, "DEEP")
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["deep-dive"]
        );
        // 描述里也搜得到
        assert_eq!(
            matches(&all, "周报")
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["weekly-report"]
        );
        assert!(
            matches(&all, "ask-matt").is_empty(),
            "hidden 的技能不该出现"
        );
        assert!(matches(&all, "broken").is_empty(), "加载失败的技能不该出现");
        assert!(matches(&all, "没有这个").is_empty());
    }

    #[test]
    fn 切换_挂上和卸下() {
        let cur = vec!["a".to_string(), "b".to_string()];
        assert_eq!(toggle(&cur, "c"), vec!["a", "b", "c"]);
        assert_eq!(toggle(&cur, "a"), vec!["b"]);
        assert_eq!(toggle(&[], "z"), vec!["z"]);
        assert_eq!(toggle(&["z".into()], "z"), Vec::<String>::new());
    }

    /// `#77`：发给引擎的是相对改法（`{add, remove}` 差集），不是完整数组。
    #[test]
    fn 切换算出相对改法() {
        let cur = vec!["a".to_string(), "b".to_string()];
        // 挂上一个新的 → 只 add 它。
        let up = toggle_change(&cur, "c");
        assert_eq!(up.add, vec!["c"]);
        assert!(up.remove.is_empty());
        // 卸下一个已有的 → 只 remove 它。
        let down = toggle_change(&cur, "a");
        assert!(down.add.is_empty());
        assert_eq!(down.remove, vec!["a"]);
        // 没变化 → 空（ConfigPatch 会把整个字段省掉）。
        assert!(relative_change(&cur, &cur).is_empty());
    }

    #[test]
    fn 输入变了就丢掉上次的写失败() {
        let mut s = Slash {
            busy: true,
            error: Some("上次失败了".into()),
        };
        s.reset();
        assert!(s.error.is_none());
        // 在途标记不归它管：请求还在飞的时候不许被一次输入清掉。
        assert!(s.busy);
    }
}
