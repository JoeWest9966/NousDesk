//! 清单校验（Desk#66）—— **纯逻辑那一半**。
//!
//! 为什么不写在 `triggers.rs` 里：那边 `State` 带一堆 GPUI `Entity`，`#[test]` 一展开
//! 就撞递归上限（`坑.md` 68）。这里只认 `TriggerValidation` 与几个数字/时刻，不认
//! `Context` / `Entity` —— 防抖代号、chip 三态、行号投影、保存拦截全在这里被 `#[test]`
//! 直接钉住；`triggers.rs` 只负责把这里的结果画出来、把请求发出去。
//!
//! 三条不许越线：
//! 1. **判定是引擎的**：`ok` / `issues` 原样收，客户端不重算「合不合法」；
//! 2. **行号是引擎的**：`issues[].line` 1 起，客户端不解析 JSON 找行；
//! 3. **老内核不背锅**：端点没声明 / 404 / 网络错 → 静默降级（不标红、不拦截、零变化），
//!    校验是锦上添花，不是保存的前置条件。

use std::time::{Duration, Instant};

use nous_engine::triggers::{TriggerIssue, TriggerValidation};

/// 编辑停顿多久才发一次校验（票面钉的 500ms）。
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(500);

/// 通过时那枚绿 chip 停留多久（「短显示后收成无 chip」）。
pub(crate) const OK_LINGER: Duration = Duration::from_millis(2500);

/// 只对这份文件调 validate。
pub(crate) const MANIFEST: &str = "nous.json";

/// 校验的五个态。`Degraded` = 这条端点在这台引擎上没有（老内核 / 没声明 / 404 / 网络错）：
/// 界面零变化，保存照旧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Validating,
    Ok,
    Err,
    Degraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Bad,
    Good,
    Busy,
}

/// 头部那枚 chip：`3 错` / `校验中` / `清单没问题`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chip {
    pub text: String,
    pub tone: Tone,
}

/// 气泡里那句话：`field: problem`，截到行宽；点开了就全文。
///
/// 不截断的话一条长 `problem` 会把整行推出屏幕，人在编辑器里看不见代码了。
pub(crate) fn bubble_text(issue: &TriggerIssue, full: bool) -> String {
    let mut text = if issue.field.is_empty() {
        issue.problem.clone()
    } else if issue.problem.is_empty() {
        issue.field.clone()
    } else {
        format!("{}: {}", issue.field, issue.problem)
    };
    if full || text.chars().count() <= BUBBLE_CHARS {
        return text;
    }
    text = text.chars().take(BUBBLE_CHARS).collect::<String>();
    text.push('…');
    text
}

/// 气泡最长多少个字（超过就截 + 省略号，点一下看全文）。
const BUBBLE_CHARS: usize = 46;

/// 一次校验的全部状态（跟着代码层的那份草稿走）。
pub(crate) struct Validate {
    phase: Phase,
    /// 最近一次**真落了地**的那份草稿原文（保存前据此决定要不要再强制校验一次）。
    checked: Option<String>,
    issues: Vec<TriggerIssue>,
    /// 防抖代号：每次编辑 +1；Timer 醒来只有代号还是最新才发请求。
    generation: u64,
    /// 已经被取走的代号（同一次停顿只发一次，不排队）。
    taken: u64,
    /// 发出去还没回来的那份草稿（回包先比原文，旧答案不许盖新文本）。
    in_flight: Option<String>,
    /// 通过的时刻，用来算绿 chip 什么时候收。
    ok_at: Option<Instant>,
    /// 点开的那一条气泡（按行号）。同一时刻只展开一条。
    expanded: Option<usize>,
    /// 头部 chip 点过了：所有气泡都展开全文（票面：点计数 chip 看完整 problem）。
    expanded_all: bool,
    /// 这一层现在打开的是哪个文件（切文件要清干净，别拿上一个文件的红行去标）。
    for_path: Option<String>,
}

impl Validate {
    pub(crate) fn new() -> Self {
        Self {
            phase: Phase::Idle,
            checked: None,
            issues: Vec::new(),
            generation: 0,
            taken: 0,
            in_flight: None,
            ok_at: None,
            expanded: None,
            expanded_all: false,
            for_path: None,
        }
    }

    pub(crate) fn phase(&self) -> Phase {
        self.phase
    }

    pub(crate) fn issues(&self) -> &[TriggerIssue] {
        &self.issues
    }

    /// 头部 chip 上那个数字：**逐条问题**计数（不是去重后的行数）。
    pub(crate) fn count(&self) -> usize {
        self.issues.len()
    }

    /// 切文件 / 离开代码层：全清。
    pub(crate) fn reset_for(&mut self, path: Option<&str>) {
        let same = self.for_path.as_deref() == path;
        self.for_path = path.map(str::to_string);
        if same {
            return;
        }
        self.phase = Phase::Idle;
        self.checked = None;
        self.issues.clear();
        self.in_flight = None;
        self.ok_at = None;
        self.expanded = None;
        self.expanded_all = false;
        self.generation += 1; // 飞着的那次回来也算过时
    }

    /// 该不该现在为这次编辑排一次防抖：只有 `nous.json` + 编辑态 + 端点可用。
    pub(crate) fn armed(&self, path: Option<&str>, editing: bool) -> bool {
        editing
            && path == Some(MANIFEST)
            && !matches!(self.phase, Phase::Degraded)
    }

    /// 端点没在 capabilities 里声明（老内核）：整件事关掉，一个请求都不发。
    pub(crate) fn disable(&mut self) {
        self.phase = Phase::Degraded;
        self.issues.clear();
        self.checked = None;
        self.in_flight = None;
        self.ok_at = None;
    }

    /// 一次编辑：代号 +1，返回这次编辑的代号。
    ///
    /// 手上已经有红行时**保持红**（别在重新校验的空档里把「保存会拦」摘掉）。
    pub(crate) fn begin_edit(&mut self) -> u64 {
        self.generation += 1;
        self.phase = if self.issues.is_empty() {
            Phase::Validating
        } else {
            Phase::Err
        };
        self.ok_at = None;
        self.generation
    }

    /// Timer 醒来：这次停顿还是最新的吗？是就取走（同一次只发一次）。
    pub(crate) fn take(&mut self, generation: u64) -> bool {
        if generation != self.generation || generation <= self.taken {
            return false;
        }
        self.taken = generation;
        true
    }

    /// 请求起飞：记下这一份草稿，chip 进「校验中」。
    pub(crate) fn start(&mut self, draft: &str) {
        self.in_flight = Some(draft.to_string());
        self.phase = Phase::Validating;
        self.ok_at = None;
    }

    /// 回包落地。`current` 是**此刻**编辑框里的原文：和发出去的那份不一样 = 旧答案，丢掉。
    ///
    /// 返回 `true` = 这份答案有效（界面照它标红）；`false` = 过时（什么都不改）。
    pub(crate) fn loaded(
        &mut self,
        draft: &str,
        current: &str,
        now: Instant,
        got: TriggerValidation,
    ) -> bool {
        // 已经没人等这个答案了（切了文件 / 降级 / 网络错已经收摊）：整条丢掉，
        // 连 phase 都不碰 —— 否则切到别的文件后 chip 会停在一个无主的「校验中」。
        if self.in_flight.is_none() {
            return false;
        }
        // 回来的是**上一趟**（人又改了、新请求已经飞出去了）：别把新那趟的登记抹了，
        // 否则新那趟的回包会被当成「没人等」直接丢。
        if self.in_flight.as_deref() != Some(draft) {
            return false;
        }
        self.in_flight = None;
        if draft != current {
            // 旧答案：别拿它标行号（行号已经对不上了），但「校验中」也别一直转。
            self.phase = if self.issues.is_empty() {
                Phase::Validating
            } else {
                Phase::Err
            };
            return false;
        }
        self.checked = Some(draft.to_string());
        self.issues = got.issues;
        if got.ok && self.issues.is_empty() {
            self.phase = Phase::Ok;
            self.ok_at = Some(now);
        } else {
            self.phase = Phase::Err;
            self.ok_at = None;
        }
        true
    }

    /// 点一条气泡：展开 / 收起它的全文。
    pub(crate) fn toggle_expanded(&mut self, line: usize) {
        self.expanded = if self.expanded == Some(line) {
            None
        } else {
            Some(line)
        };
    }

    /// 点头部计数 chip：所有气泡展开 / 收起全文。
    pub(crate) fn toggle_expanded_all(&mut self) {
        self.expanded_all = !self.expanded_all;
    }

    /// 这一条要不要写全文（自己点开过，或者 chip 全展开过）。
    pub(crate) fn shows_full(&self, line: usize) -> bool {
        self.expanded_all || self.expanded == Some(line)
    }

    /// 头部 chip 现在写「展开」还是「收起」。
    pub(crate) fn expanded_all(&self) -> bool {
        self.expanded_all
    }

    /// 端点 404 / 网络错：**静默降级**（不是「清单没问题」，也不是红错）。
    pub(crate) fn degraded(&mut self) {
        self.phase = Phase::Degraded;
        self.issues.clear();
        self.checked = None;
        self.in_flight = None;
        self.ok_at = None;
    }

    /// 一次请求没成，但**不是**「这台引擎没有这条端点」（连不上 / 500 / 回包不像话）：
    /// 这次答案作废，状态退回上一次的结论，下一次编辑再试。
    ///
    /// 不能跟 [`Self::degraded`] 混：网络抖一下就永久关掉校验，等于为了省事把功能删了。
    pub(crate) fn retry_later(&mut self) {
        self.in_flight = None;
        self.ok_at = None;
        self.phase = if self.issues.is_empty() {
            Phase::Idle
        } else {
            Phase::Err
        };
    }

    /// 要标在行上的问题：只有 `Err` 态才有（通过 / 降级 / 校验中一律不标）。
    pub(crate) fn marks(&self) -> &[TriggerIssue] {
        if self.phase == Phase::Err {
            &self.issues
        } else {
            &[]
        }
    }

    /// 这一行有没有问题（`line` 1 起；0 = 引擎没给行号，不标）。
    pub(crate) fn issue_at(&self, line: usize) -> Option<&TriggerIssue> {
        if line == 0 {
            return None;
        }
        self.issues.iter().find(|i| i.line == line)
    }

    /// 要标红的行号（1 起、去重、升序）—— 编辑态 gutter 红点用它。
    pub(crate) fn bad_lines(&self) -> Vec<usize> {
        let mut lines: Vec<usize> = self.issues.iter().map(|i| i.line).filter(|l| *l > 0).collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }

    /// 头部 chip。`None` = 不挂 chip（空闲 / 降级 / 绿 chip 已经收掉）。
    pub(crate) fn chip(&self, now: Instant) -> Option<Chip> {
        match self.phase {
            Phase::Idle | Phase::Degraded => None,
            Phase::Validating => Some(Chip {
                text: "校验中".into(),
                tone: Tone::Busy,
            }),
            Phase::Err => Some(Chip {
                text: format!("{} 错", self.count()),
                tone: Tone::Bad,
            }),
            Phase::Ok => {
                let live = self.ok_at.is_some_and(|at| now.duration_since(at) < OK_LINGER);
                live.then(|| Chip {
                    text: "清单没问题".into(),
                    tone: Tone::Good,
                })
            }
        }
    }

    /// 绿 chip 到点了：收起（回到空闲）。返回 `true` = 状态变了，外面该重画。
    pub(crate) fn expire_ok(&mut self, now: Instant) -> bool {
        if self.phase == Phase::Ok && !self.chip(now).is_some() {
            self.phase = Phase::Idle;
            self.ok_at = None;
            return true;
        }
        false
    }

    /// 保存要不要被拦。`Some(notice)` = 拦下并把这句话给人看（不发 PUT）。
    ///
    /// 只拦 `nous.json`：别的文件（`Cargo.toml` / `src/main.rs`）跟清单无关，
    /// 只读态也不拦（那时压根不该有保存这个动作）。
    pub(crate) fn block_save(&self, path: Option<&str>) -> Option<String> {
        if path != Some(MANIFEST) || self.phase != Phase::Err {
            return None;
        }
        Some(format!(
            "清单不合法，先修 {} 处（发布也会拦）",
            self.count()
        ))
    }

    /// 这份草稿要不要再校验一次（保存前的强制那一步）。
    ///
    /// 刚校验过的同一份原文就不重复打 —— 但**降级态**一律不校验（老内核）。
    pub(crate) fn needs_check(&self, draft: &str) -> bool {
        self.phase != Phase::Degraded && self.checked.as_deref() != Some(draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(field: &str, problem: &str, line: usize) -> TriggerIssue {
        serde_json::from_value(serde_json::json!({
            "field": field, "problem": problem, "line": line
        }))
        .unwrap()
    }

    fn bad() -> TriggerValidation {
        serde_json::from_value(serde_json::json!({
            "ok": false,
            "issues": [
                {"field": "params[1].type", "problem": "不认识：date", "line": 9},
                {"field": "summary", "problem": "缺字段或为空：summary", "line": 2},
                {"field": "params[1].type", "problem": "重复：date", "line": 9},
                {"field": "version", "problem": "缺字段或为空：version", "line": 0}
            ]
        }))
        .unwrap()
    }

    fn clean() -> TriggerValidation {
        serde_json::from_value(serde_json::json!({"ok": true, "issues": []})).unwrap()
    }

    fn t0() -> Instant {
        Instant::now()
    }

    /// 只有 `nous.json` + 编辑态 + 端点可用才校验；别的文件一眼都不看。
    #[test]
    fn 只对清单文件在编辑态校验() {
        let v = Validate::new();
        assert!(v.armed(Some("nous.json"), true));
        assert!(!v.armed(Some("Cargo.toml"), true), "别的文件不调 validate");
        assert!(!v.armed(Some("nous.json"), false), "只读回看不调");
        assert!(!v.armed(None, true));

        let mut off = Validate::new();
        off.disable();
        assert!(!off.armed(Some("nous.json"), true), "端点没声明 = 整件事关掉");
    }

    /// 连续输入只发最后一次：前两次的 Timer 醒来取不走，第三次取走，且只取一次。
    #[test]
    fn 连续输入只发最后一次() {
        let mut v = Validate::new();
        let g1 = v.begin_edit();
        let g2 = v.begin_edit();
        let g3 = v.begin_edit();
        assert!(!v.take(g1), "第一次的 Timer 醒来时已经过时");
        assert!(!v.take(g2), "第二次同理");
        assert!(v.take(g3), "最后一次才是要发的");
        assert!(!v.take(g3), "同一次停顿只发一次，不排队");
    }

    /// 回包落地：三条真问题 → chip `3 错`、坏行去重升序、行号 0 不标。
    #[test]
    fn 三条问题标两行且计数是三条() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        let draft = "{}";
        v.start(draft);
        assert!(v.loaded(draft, draft, t0(), bad()));
        assert_eq!(v.phase(), Phase::Err);
        assert_eq!(v.count(), 4, "计数是逐条问题，不是去重行数");
        assert_eq!(v.bad_lines(), vec![2, 9], "行号 0（引擎没给）不标行");
        assert_eq!(v.issue_at(9).unwrap().field, "params[1].type");
        assert!(v.issue_at(0).is_none());
        assert_eq!(
            v.chip(t0()),
            Some(Chip { text: "4 错".into(), tone: Tone::Bad })
        );
    }

    /// 飞着的时候人又改了：回包按旧文本算的行号不许盖上来。
    #[test]
    fn 旧答案不许盖新文本() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("old");
        assert!(!v.loaded("old", "new", t0(), bad()));
        assert_eq!(v.count(), 0, "旧答案一条都不落");
        assert_eq!(v.phase(), Phase::Validating, "别一直转，也别假装通过");
        assert!(v.needs_check("new"), "新文本还没校验过");
    }

    /// 通过：绿 chip 短显示，到点自己收成无 chip。
    #[test]
    fn 通过后绿chip短暂显示再收起() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        let now = t0();
        v.start("{}");
        assert!(v.loaded("{}", "{}", now, clean()));
        assert_eq!(v.phase(), Phase::Ok);
        assert_eq!(
            v.chip(now + Duration::from_millis(500)),
            Some(Chip { text: "清单没问题".into(), tone: Tone::Good })
        );
        assert!(v.chip(now + OK_LINGER + Duration::from_millis(1)).is_none());
        assert!(v.expire_ok(now + OK_LINGER + Duration::from_millis(1)));
        assert_eq!(v.phase(), Phase::Idle);
        assert!(!v.expire_ok(now + OK_LINGER + Duration::from_millis(2)), "收过一次就不再变");
    }

    /// 保存拦截：红的时候拦 `nous.json`，别的一概放行。
    #[test]
    fn 坏清单拦保存() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        assert!(v.block_save(Some("nous.json")).is_none(), "没校验过就不拦");
        v.start("{}");
        v.loaded("{}", "{}", t0(), bad());
        assert_eq!(
            v.block_save(Some("nous.json")),
            Some("清单不合法，先修 4 处（发布也会拦）".to_string())
        );
        assert!(v.block_save(Some("Cargo.toml")).is_none(), "别的文件不受影响");
        assert!(v.block_save(None).is_none());
    }

    /// 老内核 / 404 / 网络错：静默降级 —— 不标红、不拦保存、chip 也不挂。
    #[test]
    fn 降级之后编辑器零变化() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("{}");
        v.loaded("{}", "{}", t0(), bad());
        assert_eq!(v.count(), 4);
        v.degraded();
        assert_eq!(v.phase(), Phase::Degraded);
        assert_eq!(v.count(), 0, "降级不是「清单没问题」，也不是留着旧红行");
        assert!(v.bad_lines().is_empty());
        assert!(v.chip(t0()).is_none());
        assert!(v.block_save(Some("nous.json")).is_none(), "保存照旧");
        assert!(!v.needs_check("改了"), "老内核上保存前也不再打这一条");
    }

    /// 切文件：上一个文件的红行不许留到下一个文件上。
    #[test]
    fn 切文件清干净() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("{}");
        v.loaded("{}", "{}", t0(), bad());
        assert_eq!(v.count(), 4);
        v.reset_for(Some("src/main.rs"));
        assert_eq!(v.count(), 0);
        assert_eq!(v.phase(), Phase::Idle);
        assert!(!v.armed(Some("src/main.rs"), true));
    }

    /// 同一份草稿校验过就不再打一次（保存前的强制那步省掉一次请求）。
    #[test]
    fn 同一份草稿不重复校验() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        assert!(v.needs_check("{}"));
        v.start("{}");
        v.loaded("{}", "{}", t0(), clean());
        assert!(!v.needs_check("{}"), "刚校验过的原文");
        assert!(v.needs_check("{} "), "改了一个字节就还要校验");
    }

    /// 连不上 / 500 不是降级：这次答案作废，下次编辑再试（红行留到有新结论为止）。
    #[test]
    fn 网络错不等于老内核() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("{}");
        v.retry_later();
        assert_eq!(v.phase(), Phase::Idle);
        assert!(v.armed(Some("nous.json"), true), "下次编辑还该校验");
        assert!(v.needs_check("{}"));

        v.start("{}");
        v.loaded("{}", "{}", t0(), bad());
        v.start("改");
        v.retry_later();
        assert_eq!(v.phase(), Phase::Err, "上一轮的红行不因为一次网络错就摘掉");
        assert_eq!(v.count(), 4);
    }

    /// 只有 `Err` 态才往行上标：校验中 / 通过 / 降级都不标。
    #[test]
    fn 只有红态才标行() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        assert!(v.marks().is_empty());
        v.start("{}");
        assert!(v.marks().is_empty(), "校验中不标");
        v.loaded("{}", "{}", t0(), bad());
        assert_eq!(v.marks().len(), 4);
        v.start("改");
        assert!(v.marks().is_empty(), "重新校验的窗口里先不标");
    }

    /// 连着改两次、两个请求都在飞：先回来的那个（旧草稿）不许把新的登记抹了。
    #[test]
    fn 旧请求先回来不抹新请求() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("a");
        v.start("b"); // 第二次起飞（第一次还在路上）
        assert!(!v.loaded("a", "b", t0(), bad()), "旧答案不落");
        assert_eq!(v.phase(), Phase::Validating);
        // 新那趟的回包必须还能落下来。
        assert!(v.loaded("b", "b", t0(), bad()));
        assert_eq!(v.phase(), Phase::Err);
        assert_eq!(v.count(), 4);
    }

    /// 飞着的时候切了文件：那个回包回来时没人等它，phase 不许被拉回「校验中」。
    #[test]
    fn 切文件后迟到的回包什么都不改() {
        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("old");
        v.reset_for(Some("Cargo.toml"));
        assert!(!v.loaded("old", "old", t0(), bad()));
        assert_eq!(v.phase(), Phase::Idle, "新文件不该被旧请求拉成「校验中」");
        assert_eq!(v.count(), 0);
        assert!(v.chip(t0()).is_none());
    }

    /// 气泡写 `field: problem`，长的截到行宽；点一下看全文，点 chip 全部展开。
    #[test]
    fn 气泡截断与展开() {
        let short = issue("summary", "缺字段或为空", 2);
        assert_eq!(bubble_text(&short, false), "summary: 缺字段或为空");

        let long = issue(
            "params[1].type",
            "不认识：date，可选值只有 string / number / boolean / path / enum 这五种",
            9,
        );
        let clipped = bubble_text(&long, false);
        assert!(clipped.chars().count() <= BUBBLE_CHARS + 1, "截到行宽：{clipped}");
        assert!(clipped.ends_with('…'), "截了要有省略号：{clipped}");
        assert!(clipped.starts_with("params[1].type: 不认识：date"), "留前缀：{clipped}");
        let full = bubble_text(&long, true);
        assert!(full.ends_with("这五种"), "展开就是全文：{full}");

        let mut v = Validate::new();
        v.reset_for(Some("nous.json"));
        v.start("{}");
        v.loaded("{}", "{}", t0(), bad());
        assert!(!v.shows_full(9));
        v.toggle_expanded(9);
        assert!(v.shows_full(9));
        assert!(!v.shows_full(2), "同一时刻只展开一条");
        v.toggle_expanded(9);
        assert!(!v.shows_full(9), "再点收起");
        v.toggle_expanded_all();
        assert!(v.shows_full(2) && v.shows_full(9), "chip 全展开");
        v.toggle_expanded_all();
        assert!(!v.shows_full(2), "再点全收起");
    }
}
