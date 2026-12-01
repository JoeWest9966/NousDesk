//! 长粘贴（> 阈值）先问一句：整段入消息 / 转附件 / 取消（Desk#63 · demo 08-B 方案 B）。
//!
//! 为什么是「粘贴前询问」而不是静默转附件：6000 字的日志贴进去，之后**每一轮**都带着
//! 它算 token、进上下文。不可逆的动作多走一步，钱留在用户手里（AGENTS「先删后加」）。
//!
//! 这一层的分工：
//!
//! - **纯逻辑全在这里、全可单测**：[`should_ask`]（阈值）、[`est_tokens`]（估算）、
//!   [`intake`]（这次粘贴走哪条路）、[`hot`]（哪颗按钮挂点击）、[`thousand`]（数字排版）。
//! - **状态**是 [`Stash`]（一条 `Bar` + 按会话的暂存），由 `Desktop` 持有
//!   （`app.rs`）；这里只提供类型、文案和「切会话时怎么保管」这一小段纯逻辑。
//! - **渲染**是 [`bar`]：输入区上方一条，选择条本身不持状态、不碰 HTTP。
//!
//! 三条硬边界：
//!
//! 1. **没有假成功**（Desk#73）：「转附件」走真 `POST /v1/resources`（`EngineClient::resource_upload`，
//!    在 tokio 上跑，不占 UI 线程）；能力门仍是两半（引擎声明 + 客户端已接
//!    `CLIENT_ATTACHMENTS_READY`），理由一行可见。回包不到之前状态停在 [`Bar::Upload`]，
//!    成功后才把 `resource #<id>` 写进正文 —— 不许假上传、不许静默吞掉粘贴内容。
//! 2. **不许静默丢文本。** 走到「整段入消息 / 转附件」都原样落进输入框（不截断、不改写，
//!    附件另在末尾加一行引用）；上传失败 / 取消也把原文还回；`on_paste` 没拦到（异步剪贴板）
//!    时靠 `InputEvent::Change` 的字数增量补代价提示。
//! 3. **图片 / 文件不吞。** 剪贴板里没有文本（`ClipboardItem::text() == None`）→
//!    [`Intake::NotText`]，保持库的默认行为，另给一行「暂时只支持文本」。
//!
//! 上传的进度 / 取消状态机 [`Upload`] 在这一层、纯逻辑可单测；HTTP 与 `cx.spawn`
//! 在 `app.rs::paste_choice`。取消用 `generation` 锚隔开迟到的回包。
//!
//! D1（评审）：上传那一两秒里用户还能打字 —— 回包**不覆盖**输入框，而是按
//! [`merge_upload_text`] 把原文 + 引用追加在当前内容后面（同一段贴两次不会重复）。
//! D3（评审）：气泡里的附件卡片是**渲染层从普通正文认出来的**，见 [`split_references`]。

use std::rc::Rc;

use gpui_kit::prelude::{FluentBuilder as _, StatefulInteractiveElement as _};
use gpui_kit::*;

/// 这一帧的皮。和 `composer.rs` / `slash.rs` 同一个写法：渲染层不自己存主题。
fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

/// 多大的粘贴值得先问一句（**字**，不是字节）。
///
/// 2000 字 ≈ 一屏半的日志、约 2000 tokens 量级 —— 小到聊天不心疼，大到每轮都带着它就贵了。
/// 边界按「阈值本身就算超」：1999 不问、2000 就问（`should_ask` 的单测钉住这三档）。
pub const ASK_THRESHOLD_CHARS: usize = 2000;

/// 这次粘贴要不要先问一句。`chars` 是**字符数**（`text.chars().count()`，中文一个字算一个）。
pub fn should_ask(chars: usize) -> bool {
    chars >= ASK_THRESHOLD_CHARS
}

/// token 估算 —— **是估算，不是精确值**（界面上必须带「估算」两个字）。
///
/// 公式：CJK 字符 1 个算 1 token，其余字符 4 个算 1 token（向上取整）。
/// 真实的切分由各家的 tokenizer 决定，同一段中文不同 provider 差 10~30%；
/// 这里只需要「量级对不对」，所以故意简单到能一眼看懂、能单测。
pub fn est_tokens(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if is_cjk(ch) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    // 向上取整：4 个非 CJK 字符算一个 token（不足 4 个也算一个，别让 1 个字估成 0）。
    cjk + other.div_ceil(4)
}

/// 中日韩文字 / 全角标点 / 扩展区的汉字。够用就行：漏判只会让估算偏小一点。
fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x9FFF      // 部首扩展 ~ CJK 统一表意文字（含 3000–303F 全角标点）
            | 0xF900..=0xFAFF // 兼容汉字
            | 0xFE30..=0xFE4F // 兼容形式
            | 0xFF00..=0xFF60 // 全角 ASCII
            | 0x20000..=0x2FA1F // 扩展 B 及以后（surrogate pair 在 char 层已经是一个字）
    )
}

/// 数字排版：`6214` → `6,214`。只给「粘贴了 N 字」这种一眼要读量级的地方用。
pub fn thousand(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 一次粘贴的内容。超阈值才建，`None` 时连文本都不留（别让每次粘贴都存一份）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// 粘贴进来的原文。选「整段入消息」时**原样**落进输入框，不截断、不改写。
    pub text: String,
    /// 字符数（`text.chars().count()`）。
    pub chars: usize,
    /// token 估算（见 [`est_tokens`]）。
    pub tokens: usize,
}

impl Ask {
    /// 超阈值就地建一条；没到阈值返回 `None`（调用方就当普通粘贴放行）。
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        let chars = text.chars().count();
        should_ask(chars).then(|| Self {
            tokens: est_tokens(&text),
            chars,
            text,
        })
    }

    /// 选择条上那句：「📋 粘贴了 6,214 字（约 2,900 tokens · 估算）」。
    pub fn header(&self) -> String {
        format!(
            "📋 粘贴了 {} 字（约 {} tokens · 估算）",
            thousand(self.chars),
            thousand(self.tokens)
        )
    }
}

/// 「整段入消息」之后留在状态区的那一行：这一轮要花多少（**不阻塞发送**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// 整条消息的字数（不是只算粘贴那一段 —— 每轮带的是整条）。
    pub chars: usize,
    pub tokens: usize,
}

impl Cost {
    /// 从整条消息现算。`chars` 与 `tokens` 同一份来源，不会出现「字数按粘贴、token 按全文」。
    pub fn for_text(text: &str) -> Self {
        Self {
            chars: text.chars().count(),
            tokens: est_tokens(text),
        }
    }

    /// 「⚠ 占约 2,900 tokens/轮（估算）· 输入框 6,214 字」。
    pub fn line(&self) -> String {
        format!(
            "⚠ 占约 {} tokens/轮（估算）· 输入框 {} 字",
            thousand(self.tokens),
            thousand(self.chars)
        )
    }
}

/// 输入区上方那条选择条（一次只有一条）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bar {
    /// 刚粘贴了超阈值文本，等用户选路。
    Ask(Ask),
    /// 已经决定「整段入消息」（或 `on_paste` 没拦到的兜底）：留一行代价，不阻塞。
    Cost(Cost),
    /// 一行提示（剪贴板里不是文本等）。
    Note(String),
    /// Desk#73：上传失败的**红字**（原文已还回输入框，不假装成功）。
    Error(String),
    /// Desk#73：上传中。原地占着选择条的位置，显示阶段 + 取消。
    Upload(Upload),
}

/// 选择条**按会话**暂存（Desk#63 评审 P0-1）。
///
/// 以前 `select_session_inner` 无条件 `paste = None`：`Bar::Ask` 里暂存的那几千字
/// 被静默丢掉 —— 而 decisions 写着「取消是唯一允许粘贴文本消失的出口」。SSE `done`
/// 与补发后的 `select_session(id, true)` 必踩这条路。
///
/// 现在切会话只是把它**收进暂存**：切回来还在；只有「整段入消息 / 转附件 / 取消 /
/// 发送出去」这四个明确出口才真的清掉。
///
/// 无主（还没选中任何会话时贴的）那条不进暂存：它本来就挂在屏幕上，收进某条会话名下
/// 反而是记错了账。
#[derive(Debug, Default)]
pub struct Stash {
    current: Option<Bar>,
    /// 场上这条属于哪条会话。`None` = 还没归到任何会话。
    owner: Option<i64>,
    /// 别的会话名下压着的那几条（最新的在前）。
    parked: Vec<(i64, Bar)>,
}

/// 最多替几条会话记着。跟 `draft_store` 的会话上限一个量级：这是人眼看得见的东西，
/// 十几个会话前贴的文本还留着就够了；再多说明出事了。
const PARKED: usize = 16;

impl Stash {
    /// 场上那条（`None` = 不渲染）。
    pub fn current(&self) -> Option<&Bar> {
        self.current.as_ref()
    }

    /// 场上那条属于哪条会话（`None` = 无主）。非 test 构建里只由测试消费。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn owner(&self) -> Option<i64> {
        self.owner
    }

    /// 记一条：归到 `owner` 名下。同一条会话名下最多一条（两条选择条同时在场上本来
    /// 就不成立），新的顶掉旧的。
    pub fn put(&mut self, owner: Option<i64>, bar: Bar) {
        self.clear();
        self.current = Some(bar);
        self.owner = owner;
    }

    /// 取走场上那条（处理它的时候用）。
    pub fn take(&mut self) -> Option<Bar> {
        self.current.take()
    }

    /// 处理完了（发送出去 / 换了路 / 取消）：场上那条和它名下的暂存一起清掉。
    pub fn clear(&mut self) {
        self.current = None;
        if let Some(owner) = self.owner {
            self.parked.retain(|(id, _)| *id != owner);
        }
    }

    /// 切会话：把当前这条收进暂存（**不丢**），把新会话那条取出来。
    pub fn switch(&mut self, next: i64) {
        if let Some(bar) = self.current.take() {
            match self.owner {
                // 旧会话名下的：收起来，切回来还在。
                Some(prev) if prev != next => {
                    self.parked.retain(|(id, _)| *id != prev);
                    self.parked.insert(0, (prev, bar));
                    self.parked.truncate(PARKED);
                }
                // 同一条会话（SSE 结束后刷新）/ 无主：原地不动。
                _ => self.current = Some(bar),
            }
        }
        if self.current.is_none()
            && let Some(pos) = self.parked.iter().position(|(id, _)| *id == next)
        {
            self.current = Some(self.parked.remove(pos).1);
        }
        self.owner = Some(next);
    }

    /// 这条会话名下是不是还压着一条（单测与面板看它）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn parked(&self, id: i64) -> Option<&Bar> {
        self.parked.iter().find(|(sid, _)| *sid == id).map(|(_, b)| b)
    }
}

/// 上传中的那一步。引擎一次回话、拿不到字节级进度，所以不画假的百分比 ——
/// 只有「正在整理 / 正在等引擎」两档真实阶段（demo attach-73 方案 A）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadPhase {
    /// 本地把粘贴字节拷进请求体。
    Preparing,
    /// tokio 任务已发出 HTTP，等回包。
    Sending,
}

impl UploadPhase {
    /// 选择条上行里的那一句（不说百分比，不假装知道传了多少字节）。
    pub fn line(self, chars: usize, bytes: usize) -> String {
        let what = match self {
            Self::Preparing => "正在整理附件",
            Self::Sending => "正在上传附件",
        };
        format!("⏳ {what}… {} 字 / {} 字节", thousand(chars), thousand(bytes))
    }
}

/// 一次上传的状态机。纯逻辑：不碰 GPUI、不碰 HTTP、不读时钟 —— 可单测。
///
/// 硬规矩（Desk#73）：
/// - `generation` 是取消锚：取消就涨代号，仍在飞的回包对不上就丢掉；
/// - 进度只有两档真实阶段，没有假百分比；
/// - 原文在成功 / 取消 / 失败三条出口都要还回，不许吞掉粘贴内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub text: String,
    pub chars: usize,
    pub bytes: usize,
    pub name: String,
    pub phase: UploadPhase,
    pub generation: u64,
}

impl Upload {
    /// 从一次 `Bar::Ask` 起一趟上传。
    pub fn begin(ask: Ask, name: String, generation: u64) -> Self {
        let bytes = ask.text.len();
        Self {
            text: ask.text,
            chars: ask.chars,
            bytes,
            name,
            phase: UploadPhase::Preparing,
            generation,
        }
    }

    /// 回包在途：切到 `Sending`。代号不对就忽略（已取消 / 已开新的一趟）。
    pub fn sending(&mut self, generation: u64) {
        if self.is_current(generation) {
            self.phase = UploadPhase::Sending;
        }
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    /// 上传条上的那一行。
    pub fn line(&self) -> String {
        self.phase.line(self.chars, self.bytes)
    }

    /// 成功回包：把引用附在原文末尾，一并写回输入框（不许吞粘贴内容）。
    /// 迟到（已取消 / 已开新的一趟）的一律 `Stale`。
    /// `current` 是**回包那一刻输入框里的字**：上传期间新打的字靠它保住。
    pub fn finish(self, generation: u64, id: &str, current: &str) -> UploadOutcome {
        if !self.is_current(generation) {
            return UploadOutcome::Stale;
        }
        let reference = Self::reference(id, &self.name);
        UploadOutcome::Succeeded {
            text: merge_upload_text(current, &self.text, &reference),
            reference,
        }
    }

    /// 失败：原文还回。迟到（已取消 / 已开新的一趟）的一律 `Stale`。
    pub fn failed(self, generation: u64) -> UploadOutcome {
        if !self.is_current(generation) {
            return UploadOutcome::Stale;
        }
        UploadOutcome::Reverted { text: self.text }
    }

    /// 上传成功后写进正文末尾的那一段引用。`id` 来自引擎回包，客户端不自己编号。
    pub fn reference(id: &str, name: &str) -> String {
        format!("resource #{id} {name}")
    }
}

/// 切会话时作废在飞的上传（D2，纯逻辑供 `app.rs::select_session_inner` 调用）。
/// 涨代号让迟到回包对不上，并把 `Upload` 从场上拿走 —— 原文由 `Stash` 按现有语义
/// 收进旧会话名下，这里不碰它。返回 `true` = 刚才确实作废了一趟。
pub fn invalidate_upload_on_switch(upload: &mut Option<Upload>, generation: &mut u64) -> bool {
    if upload.take().is_some() {
        *generation = generation.wrapping_add(1);
        true
    } else {
        false
    }
}

/// 上传回包写回输入框的**追加**语义（D1）。
///
/// - `current` 空 → 等于整段写入（原文 + 引用）；
/// - `current` 有用户新打的字 → 原文接在后面，引用落**正文末尾**；
/// - 原文已经在里面（同一段贴了两次 / 回包重放）→ 不重复贴原文，只保证末尾一条引用。
///
/// 这是纯字符串逻辑，不碰 GPUI / HTTP，三档都能单测。`draft_fill` 那条通道仍是整体替换，
/// 这里做的是**填进去之前要填什么**，不碰切会话恢复草稿那条路。
pub fn merge_upload_text(current: &str, pasted: &str, reference: &str) -> String {
    let base = current.trim_end();
    let mut out = if base.is_empty() {
        pasted.to_string()
    } else if pasted.is_empty() || base.contains(pasted) {
        base.to_string()
    } else {
        format!("{base}\n{pasted}")
    };
    // 引用也去重：同一条贴两次不该在正文里出现两行一样的 `resource #…`。
    if !out.contains(reference) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(reference);
    }
    out
}

/// 正文里一条 `resource #<id> <原名>` 引用（D3）。
///
/// **只认这一种形状**：`id` 是 `r-` 开头 + 至少一位数字，`name` 是非空的一行文字。
/// 消息格式仍是普通正文 —— 内核不认附件类型，卡片只是渲染层从正文里认出来的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub id: String,
    pub name: String,
}

/// 把正文里形如 `resource #r-12 deploy.log` 的**整行**切出来。
///
/// 其它行（包括 `resource #12`、`resource #r-1`、`resource  #r-1 x` 这些差一点的形状）
/// 原样留在正文，顺序不变。返回 `(剩余正文, 引用列表)`。
pub fn split_references(text: &str) -> (String, Vec<Reference>) {
    let mut body = Vec::new();
    let mut refs = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("resource #")
            && let Some((id, name)) = rest.split_once(' ')
            && !id.is_empty()
            && id.starts_with("r-")
            && id[2..].bytes().all(|b| b.is_ascii_digit())
            && !name.trim().is_empty()
        {
            refs.push(Reference { id: id.to_string(), name: name.trim().to_string() });
        } else {
            body.push(line);
        }
    }
    // `lines()` 丢掉末行换行；原文没有结尾换行时不要凭空加一个。
    let mut out = body.join("\n");
    if text.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    (out, refs)
}

/// 一条纯逻辑的出口描述：调用方据此决定往输入框里写什么、画哪条提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadOutcome {
    /// 成功：原文 + 引用（一起写回输入框），以及单独那句引用（画提示）。
    Succeeded { text: String, reference: String },
    /// 失败 / 取消：原文原位还回，红字由调用方写。
    Reverted { text: String },
    /// 这一趟已被取消（回包迟到）：什么都不做。
    Stale,
}

/// 选择条上的三颗按钮。`Cancel` 在 [`Bar::Cost`] / [`Bar::Note`] / [`Bar::Upload`]
/// 上就是「收起」（上传中则是「取消上传」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// 整段入消息：原样落进输入框，补一行代价提示。
    Full,
    /// 转附件（Desk#73：真上传）。能不能按的唯一判定在 [`hot`]。
    Attach,
    Cancel,
}

/// 这颗按钮挂不挂点击。**唯一的判定**（渲染从它派生，单测钉住）：
/// 转附件在能力没声明时不挂 handler —— 灰且真按不动，不是「灰着还能点」。
pub fn hot(choice: Choice, attach_enabled: bool) -> bool {
    match choice {
        Choice::Attach => attach_enabled,
        Choice::Full | Choice::Cancel => true,
    }
}

/// 一次粘贴往哪走（纯函数；真正的剪贴板读取在 `app.rs` 的 `on_paste`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intake {
    /// 拦下来先问（返回 `true` = 吃掉这次粘贴）。
    Ask(Ask),
    /// 短文本：放行，交给库自己插（返回 `false`）。
    Insert,
    /// 剪贴板里没有文本（图片 / 文件）：放行（库有自己的默认行为），另给一行提示。
    NotText,
}

/// `on_paste` 拿到的那段文本 → 走哪条路。
///
/// 只有「文本 + 超阈值」才拦。图片（`ClipboardItem::Image`，`text()` 为 `None`）和
/// 复制文件（`text()` 给的是路径文本，通常很短）都走默认行为 —— 不静默吞掉。
pub fn intake(text: Option<&str>) -> Intake {
    match text {
        None => Intake::NotText,
        Some(text) => match Ask::new(text) {
            Some(ask) => Intake::Ask(ask),
            None => Intake::Insert,
        },
    }
}

/// 点一颗按钮的回调。`Rc` 是为了三颗按钮共用同一个闭包（照 `slash::OnPick` 的写法）。
pub type OnChoice = Rc<dyn Fn(&Choice, &mut Window, &mut App) + 'static>;

/// 画输入区上方那条。`attach_reason` = 转附件为什么按不动（`None` = 能按）。
pub fn bar(state: &Bar, attach_reason: Option<String>, on_choice: OnChoice) -> AnyElement {
    match state {
        Bar::Ask(ask) => ask_bar(ask, attach_reason, &on_choice),
        // 上传中：原地换进度行 + 取消（demo attach-73 方案 A），不是另一张浮层。
        Bar::Upload(up) => upload_bar(up, &on_choice),
        // 代价提示是警告色：它说的是「这一轮会贵」，不是「出错了」。
        Bar::Cost(cost) => line_bar(cost.line(), Tone::Warn, "收起", &on_choice),
        Bar::Note(text) => line_bar(text.clone(), Tone::Info, "关闭", &on_choice),
        // 失败红字：danger 底 + danger 字，不产生「看起来成功」的气泡。
        Bar::Error(text) => line_bar(text.clone(), Tone::Danger, "关闭", &on_choice),
    }
}

/// 一条提示的底色：信息（主色浅底）/ 警告（警告浅底）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Info,
    Warn,
    Danger,
}

impl Tone {
    fn bg(self) -> u32 {
        match self {
            Tone::Info => t().p.accent_soft,
            Tone::Warn => t().p.warn_soft,
            Tone::Danger => t().p.danger_soft,
        }
    }

    fn fg(self) -> u32 {
        match self {
            Tone::Info => t().p.accent_fg,
            Tone::Warn => t().p.warn,
            Tone::Danger => t().p.danger_fg,
        }
    }
}

/// 「📋 粘贴了 N 字…」+ 三颗按钮（demo 08-B 的 `sysbar info` 那一行）。
fn ask_bar(ask: &Ask, attach_reason: Option<String>, on_choice: &OnChoice) -> AnyElement {
    let attach_enabled = attach_reason.is_none();
    div()
        .flex()
        .flex_col()
        .gap(t().d(4.))
        .w_full()
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgba(t().p.accent_tint))
        .bg(rgb(Tone::Info.bg()))
        .px(t().d(10.))
        .py(t().d(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(8.))
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(t().fs(12.5))
                        .text_color(rgb(Tone::Info.fg()))
                        .child(ask.header()),
                )
                .child(paste_button(
                    "paste-full",
                    "整段入消息",
                    BtnStyle::Plain,
                    handler(on_choice, Choice::Full, true),
                ))
                .child(paste_button(
                    "paste-attach",
                    // 「（推荐）」只在真能按的时候出现：灰着还写「推荐」就是指向一颗
                    // 永远按不动的按钮（评审 2026-12-05）。
                    if attach_enabled { "转附件（推荐）" } else { "转附件" },
                    BtnStyle::Primary,
                    handler(on_choice, Choice::Attach, attach_enabled),
                ))
                .child(paste_button(
                    "paste-cancel",
                    "取消",
                    BtnStyle::Ghost,
                    handler(on_choice, Choice::Cancel, true),
                )),
        )
        // 理由一行可见：灰按钮旁边必须说清为什么灰（AGENTS：理由另一处给，不许只写在注释里）。
        .children(
            attach_reason.map(|reason| {
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.muted))
                    .child(reason)
            }),
        )
        .into_any_element()
}

/// 上传中的那一行（demo attach-73 方案 A：选择条**原地**变，不另起一张卡）。
///
/// 进度只有两档真阶段，不画假的百分比；脉动小方块用 GPUI 的 `with_animation`
/// 做（`repeat()` 900ms，明暗 0.35–1.0），跟 `triggers.rs` 的「在等」同一套。
fn upload_bar(up: &Upload, on_choice: &OnChoice) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .w_full()
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgba(t().p.accent_tint))
        .bg(rgb(Tone::Info.bg()))
        .px(t().d(10.))
        .py(t().d(7.))
        .child(
            div()
                .flex_none()
                .size(t().d(7.))
                .rounded(t().r(3.5))
                .bg(rgb(t().p.accent))
                .with_animation(
                    ElementId::Name("attach-upload-busy".into()),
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
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(12.5))
                .text_color(rgb(Tone::Info.fg()))
                .child(up.line()),
        )
        .child(paste_button(
            "paste-attach-cancel",
            "取消上传",
            BtnStyle::Ghost,
            handler(on_choice, Choice::Cancel, true),
        ))
        .into_any_element()
}

/// 一行提示 + 一颗「收起 / 关闭」（`Bar::Cost` / `Bar::Note`）。
fn line_bar(text: String, tone: Tone, dismiss: &'static str, on_choice: &OnChoice) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .w_full()
        .rounded(t().r(6.))
        .border(t().d(1.))
        .border_color(rgb(tone.bg()))
        .bg(rgb(tone.bg()))
        .px(t().d(10.))
        .py(t().d(6.))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .overflow_hidden()
                .text_ellipsis()
                .text_size(t().fs(12.))
                .text_color(rgb(tone.fg()))
                .child(text),
        )
        .child(paste_button(
            "paste-dismiss",
            dismiss,
            BtnStyle::Ghost,
            handler(on_choice, Choice::Cancel, true),
        ))
        .into_any_element()
}

/// 一颗按钮的点击回调。`None` = 灰掉：不挂 handler、不画可点光标。
type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// 一颗按钮挂不挂 handler。`hot()` 是唯一判定；灰掉的那颗拿到 `None` = 真按不动。
fn handler(on_choice: &OnChoice, choice: Choice, enabled: bool) -> Option<OnClick> {
    if !hot(choice, enabled) {
        return None;
    }
    let cb = Rc::clone(on_choice);
    Some(Rc::new(move |_event: &ClickEvent, window, cx| {
        cb(&choice, window, cx)
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BtnStyle {
    /// 白底描边（「整段入消息」）。
    Plain,
    /// 主色实心（「转附件」）。
    Primary,
    /// 只有字（「取消 / 收起」）。
    Ghost,
}

/// 选择条上的按钮。用 `div` 手搓（和 `composer::action_button` 同理）：这几颗的
/// 尺寸 / 圆角 / 禁用三态都是 demo 08-B 的，套组件反而要一层层覆盖。
///
/// **`pending` 为 `None` 时这里不挂 `on_click`、不画可点光标** —— 这是「灰且按不动」
/// 的唯一渲染入口（`hot()` 的判定经 `handler()` 递进来）。
fn paste_button(
    id: &'static str,
    label: &'static str,
    style: BtnStyle,
    pending: Option<OnClick>,
) -> AnyElement {
    let enabled = pending.is_some();
    let (bg, fg, border) = match (style, enabled) {
        (BtnStyle::Primary, true) => (t().p.accent, t().p.on_accent, t().p.accent),
        (BtnStyle::Primary, false) => (t().p.hover, t().p.disabled, t().p.hover),
        (BtnStyle::Plain, _) => (t().p.panel, t().p.text_2, t().p.line_strong),
        (BtnStyle::Ghost, _) => (Tone::Info.bg(), Tone::Info.fg(), Tone::Info.bg()),
    };
    div()
        .id(ElementId::Name(id.into()))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(22.))
        .px(t().d(10.))
        .rounded(t().r(4.))
        .border(t().d(1.))
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(t().fs(11.5))
        .text_color(rgb(fg))
        .when(enabled, |el| el.cursor_pointer())
        .when_some(pending, |el, cb| {
            el.on_click(move |event: &ClickEvent, window, cx| cb(event, window, cx))
        })
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // 不 `use super::*`：gpui 的重导出宏在测试 mod 里再展开一层会撞递归上限
    // （`composer.rs` 的测试也是这么写的）。
    use super::{
        ASK_THRESHOLD_CHARS, Ask, Bar, Choice, Cost, Intake, PARKED, Reference, Stash, Upload,
        UploadOutcome, UploadPhase, est_tokens, hot, intake, invalidate_upload_on_switch,
        merge_upload_text, should_ask, split_references, thousand,
    };

    /// 阈值边界三档：1999 不问、2000 就问、2001 也问。
    /// 这条是「不可逆多走一步」的判据 —— 边界漂一格，6000 字的日志就可能悄悄全进上下文。
    #[test]
    fn should_ask_edge_is_exactly_the_threshold() {
        assert_eq!(ASK_THRESHOLD_CHARS, 2000);
        assert!(!should_ask(0));
        assert!(!should_ask(1999));
        assert!(should_ask(2000), "阈值本身算超：贴满 2000 字就该问");
        assert!(should_ask(2001));
        assert!(should_ask(6000));
    }

    /// token 估算是**估算**：公式写死在文档里，这里钉住量级 + 「不足一个 token 也算 1」。
    #[test]
    fn est_tokens_is_a_documented_estimate() {
        assert_eq!(est_tokens(""), 0);
        // 非 CJK：4 个算 1 个 token，向上取整。
        assert_eq!(est_tokens("abcd"), 1);
        assert_eq!(est_tokens("abcde"), 2);
        assert_eq!(est_tokens("abcdefgh"), 2);
        // CJK：一个字算一个。
        assert_eq!(est_tokens("你好"), 2);
        // 混排相加：2 个汉字 + 4 个 ASCII。
        assert_eq!(est_tokens("你好abcd"), 3);
        // 全角标点按 CJK 算（`，` 是 U+FF0C）。
        assert_eq!(est_tokens("，"), 1);
        // 量级锚：6000 个汉字 ≈ 6000，不该估成 1500（那是按 4 字符/token 一刀切）。
        let cjk = "汉".repeat(6000);
        assert_eq!(est_tokens(&cjk), 6000);
        // 6000 个 ASCII ≈ 1500。
        assert_eq!(est_tokens(&"a".repeat(6000)), 1500);
    }

    /// 数字排版：一眼读量级用，别让 6214 和 621 混成一样长。
    #[test]
    fn thousand_groups_digits() {
        assert_eq!(thousand(0), "0");
        assert_eq!(thousand(999), "999");
        assert_eq!(thousand(1000), "1,000");
        assert_eq!(thousand(6214), "6,214");
        assert_eq!(thousand(1_234_567), "1,234,567");
    }

    /// 一次粘贴走哪条路：短文本放行、超阈值拦下、没有文本（图片 / 文件）放行并提示。
    #[test]
    fn intake_picks_the_route_for_one_paste() {
        assert_eq!(intake(Some("短")), Intake::Insert);
        assert_eq!(
            intake(Some(&"a".repeat(1999))),
            Intake::Insert,
            "没到阈值就是普通粘贴，别问"
        );
        assert_eq!(intake(None), Intake::NotText, "图片 / 文件不许静默吞掉");

        let text = "日".repeat(2001);
        match intake(Some(&text)) {
            Intake::Ask(ask) => {
                assert_eq!(ask.chars, 2001);
                assert_eq!(ask.tokens, 2001);
                assert_eq!(ask.text, text, "原文必须原样留着（整段入消息要一字不差）");
            }
            other => panic!("2001 字必须拦下来问一句，实际 {other:?}"),
        }
    }

    /// 选择条文案：字数和 token 都要带着，「估算」两个字必须在 —— 别假装精确。
    #[test]
    fn ask_header_says_how_much_and_that_it_is_an_estimate() {
        let ask = Ask::new("汉".repeat(6214)).unwrap();
        let header = ask.header();
        assert_eq!(header, "📋 粘贴了 6,214 字（约 6,214 tokens · 估算）");
        assert!(header.contains("估算"), "token 是估算，界面上必须说出来");

        let mixed = Ask::new("汉".repeat(1999) + "abcd").unwrap();
        assert_eq!(mixed.chars, 2003);
        assert_eq!(mixed.tokens, 2000);
    }

    /// 「整段入消息」之后那行代价：按**整条消息**算，不阻塞。
    #[test]
    fn cost_line_counts_the_whole_message() {
        let cost = Cost::for_text(&("汉".repeat(6000) + &"a".repeat(400)));
        assert_eq!(cost.chars, 6400);
        assert_eq!(cost.tokens, 6100);
        assert_eq!(cost.line(), "⚠ 占约 6,100 tokens/轮（估算）· 输入框 6,400 字");
    }

    /// Desk#63 评审 P0-1：切会话**不许**把暂存的粘贴文本丢掉。
    ///
    /// 以前 `select_session_inner` 无条件 `paste = None`：SSE `done` 与补发后的
    /// `select_session(id, true)` 都会把 `Bar::Ask` 里那 6000 字静默吃掉，
    /// 而 decisions 写着「取消是唯一允许粘贴文本消失的出口」。
    #[test]
    fn paste_bar_follows_its_session_and_survives_a_switch() {
        let ask = || Bar::Ask(Ask::new("汉".repeat(3000)).unwrap());
        let mut stash = Stash::default();

        // 会话 1 贴了一大段：归 1。
        stash.put(Some(1), ask());
        assert_eq!(stash.owner(), Some(1));
        assert!(matches!(stash.current(), Some(Bar::Ask(_))));

        // 切到 2：1 的那条收进暂存，场上换 2 的（没有 = 空）。
        stash.switch(2);
        assert!(stash.current().is_none(), "换到的会话本来就没贴过东西");
        assert_eq!(stash.owner(), Some(2));
        assert!(
            matches!(stash.parked(1), Some(Bar::Ask(_))),
            "会话 1 的那条必须留着：换回来还在"
        );

        // 切回 1：原文一字不差地回来。
        stash.switch(1);
        match stash.current() {
            Some(Bar::Ask(a)) => assert_eq!(a.chars, 3000),
            other => panic!("换回来该是原来那条，实际 {other:?}"),
        }
        assert!(stash.parked(1).is_none(), "取出来了就别再压着");

        // 同一条会话再切一次（SSE 结束后的刷新）：场上那条不动。
        stash.switch(1);
        assert!(stash.current().is_some(), "同一条会话的刷新不许清掉选择条");

        // 处理完（发送 / 选路 / 取消）：场上和暂存都清。
        let _ = stash.take();
        stash.switch(2);
        stash.switch(1);
        assert!(stash.current().is_none());
        stash.put(Some(1), ask());
        stash.clear();
        assert!(stash.current().is_none());
        assert!(stash.parked(1).is_none());
    }

    /// 无主（还没选中会话时贴的）那条留在屏幕上：收进某条会话名下才是记错了账。
    #[test]
    fn an_ownerless_paste_stays_on_screen_after_a_switch() {
        let mut stash = Stash::default();
        stash.put(None, Bar::Note("图片".into()));
        stash.switch(7);
        assert_eq!(stash.owner(), Some(7));
        assert!(stash.current().is_some(), "无主那条被收进会话 7 名下了");
    }

    /// D2：切会话时把在飞的上传作废 —— 代号涨一格、场上 `Upload` 清掉，
    /// 原文按现有 `Stash` 语义收进旧会话名下（切回来还在），绝不静默丢。
    /// 迟到的回包（旧代号）必须是 `Stale`，不许写进新会话的输入框。
    #[test]
    fn switching_session_invalidates_a_live_upload_without_losing_its_text() {
        let ask = Ask::new("汉".repeat(3000)).unwrap();
        let text = ask.text.clone();
        let mut live = Some(Upload::begin(ask, "pasted.txt".into(), 7));
        let mut generation = 7;
        let mut stash = Stash::default();
        stash.put(Some(1), Bar::Upload(live.clone().unwrap()));

        // 与 `select_session_inner` 同一顺序：先作废上传，再让 `Stash` 收进旧会话。
        assert!(invalidate_upload_on_switch(&mut live, &mut generation));
        stash.switch(2);
        assert!(live.is_none(), "切会话必须作废在飞的上传");
        assert_eq!(generation, 8, "代号涨一格，隔开迟到的回包");
        assert!(
            matches!(stash.parked(1), Some(Bar::Upload(_))),
            "原文随 `Stash` 暂存到旧会话，不许静默丢"
        );
        let old = match stash.parked(1) {
            Some(Bar::Upload(up)) => up.clone(),
            other => panic!("旧会话名下该是上传条：{other:?}"),
        };
        // 真回包处理会先看场上那趟还在不在、代号对不对（`this.paste_upload` + gen），
        // 这两条任一不过就是 Stale；这里把同一判定显式写出来钉住。
        let late_is_stale = live.is_none() || !old.is_current(7) || generation != 7;
        assert!(
            late_is_stale,
            "切会话后迟到回包必须判 Stale（场上没上传 / 代号已涨）"
        );
        // 切回旧会话：原文还在，重新按「转附件」起一趟（新代号）。
        stash.switch(1);
        assert!(matches!(stash.current(), Some(Bar::Upload(_))));
        generation += 1;
        live = Some(Upload::begin(
            Ask::new(text).unwrap(),
            "pasted.txt".into(),
            generation,
        ));
        assert!(live.as_ref().unwrap().is_current(generation));

        // 没在传的时候切会话：代号不动（别把锚白白涨掉）。
        let after = generation;
        live = None;
        assert!(!invalidate_upload_on_switch(&mut live, &mut generation));
        assert_eq!(generation, after);
    }

    /// 暂存条数封顶：切过十几个会话之后最老的那条被挤掉，但场上那条永远在。
    #[test]
    fn parked_bars_are_capped() {
        let mut stash = Stash::default();
        for id in 0..40 {
            stash.put(Some(id), Bar::Note(format!("会话 {id}")));
            stash.switch(id + 1);
        }
        let kept = (0..41).filter(|id| stash.parked(*id).is_some()).count();
        assert_eq!(kept, PARKED, "暂存条数该封在 {PARKED}");
        assert!(stash.parked(39).is_some(), "最近的几条留着");
        assert!(stash.parked(0).is_none(), "最老的被挤掉");
    }

    /// 结构断言：`select_session_inner` 里不许再出现 `paste = None` ——
    /// 那正是把暂存文本静默丢掉的写法（改回去这条会红）。
    #[test]
    fn session_switch_never_blanks_the_paste_stash() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("app.rs");
        let src = std::fs::read_to_string(&path).unwrap();
        let inner = src
            .split("fn select_session_inner(")
            .nth(1)
            .expect("切会话那段在")
            .split("\n    fn ")
            .next()
            .expect("函数体闭合");
        let blank = ["self.paste", " = None;"].concat();
        assert!(
            !inner.contains(&blank),
            "切会话不许把选择条清空（`paste = None`）：暂存的粘贴文本会静默消失"
        );
        assert!(inner.contains("self.paste.switch(id)"), "切会话该走按会话暂存");
        assert!(
            inner.contains("invalidate_upload_on_switch"),
            "D2：切会话必须作废在飞的上传（否则回包写进新会话）"
        );
    }

    /// D1：回包时输入框里新打的字必须保住；原文不能丢，引用在最后一行，
    /// 同一段贴两次不会把原文（或同一条引用）写进去两遍。
    /// 注意这条只测纯函数，不碰 `draft_fill` 那条「整体替换」的通道。
    #[test]
    fn upload_finish_appends_to_whatever_is_in_the_input_now() {
        let pasted = "deploy 日志第 1 行";
        let reference = "resource #r-1 deploy.log";
        assert_eq!(
            merge_upload_text("", pasted, reference),
            format!("{pasted}\n{reference}"),
            "输入框空 == 整段写入"
        );
        assert_eq!(
            merge_upload_text("我新打的", pasted, reference),
            format!("我新打的\n{pasted}\n{reference}"),
            "D1：上传时新打的字不许被整体覆盖"
        );
        assert_eq!(
            merge_upload_text(pasted, pasted, reference),
            format!("{pasted}\n{reference}"),
            "原文已经在里面就不要再贴一遍"
        );
        assert_eq!(
            merge_upload_text(
                &format!("我新打的\n{pasted}\n{reference}"),
                pasted,
                reference
            ),
            format!("我新打的\n{pasted}\n{reference}"),
            "同一段贴两次：原文与引用都不重复"
        );
    }

    /// D3：正文里的引用是普通正文，渲染层只认严格的一行形状。
    #[test]
    fn split_references_only_takes_exact_reference_lines() {
        assert_eq!(split_references("只是普通正文"), ("只是普通正文".into(), vec![]));
        let one = "先看日志\nresource #r-12 deploy.log\n谢谢";
        assert_eq!(
            split_references(one),
            (
                "先看日志\n谢谢".into(),
                vec![Reference { id: "r-12".into(), name: "deploy.log".into() }]
            )
        );
        let many = "resource #r-1 a.txt\n中间一行\nresource #r-22 中文 名字.txt";
        assert_eq!(
            split_references(many),
            (
                "中间一行".into(),
                vec![
                    Reference { id: "r-1".into(), name: "a.txt".into() },
                    Reference { id: "r-22".into(), name: "中文 名字.txt".into() },
                ]
            )
        );
        // 差一点的形状全都不认，一行也不许从正文里消失。
        let near = "resource #12 x\nresource #r-1\nresource  #r-1 x\nresource #r-x y\nresource #r-1 ";
        assert_eq!(split_references(near), (near.to_string(), vec![]));
        // 尾随换行按原样保留。
        assert_eq!(
            split_references("正文\nresource #r-3 a.txt\n"),
            ("正文\n".into(), vec![Reference { id: "r-3".into(), name: "a.txt".into() }])
        );
    }

    /// 灰掉的按钮真的按不动：`hot()` 是唯一判定，渲染从它派生。
    #[test]
    fn attach_is_only_hot_when_the_engine_declares_upload() {
        assert!(!hot(Choice::Attach, false), "引擎没声明 → 不挂 handler");
        assert!(hot(Choice::Attach, true));
        for choice in [Choice::Full, Choice::Cancel] {
            assert!(hot(choice, false), "{choice:?} 跟上传能力无关");
            assert!(hot(choice, true));
        }
    }

    /// 灰态文案不许带「推荐」：那颗按钮永远按不动时还写「推荐」就是骗点击。
    #[test]
    fn the_recommendation_word_only_appears_when_the_button_works() {
        let src = include_str!("attachments.rs");
        let head = src.split("mod tests").next().expect("生产代码在前");
        assert!(
            head.contains("if attach_enabled { \"转附件（推荐）\" } else { \"转附件\" }"),
            "「（推荐）」必须跟着能力门走，不能无条件写上"
        );
        assert_eq!(
            head.matches("转附件（推荐）").count(),
            1,
            "「转附件（推荐）」只该出现在这一处条件表达式里"
        );
    }

    /// 三种条各有各的出口；`Bar` 是 `Desktop` 的字段，克隆一份不该改变语义。
    #[test]
    fn bar_variants_are_what_they_say() {
        let ask = Ask::new("汉".repeat(3000)).unwrap();
        assert_eq!(Bar::Ask(ask.clone()).clone(), Bar::Ask(ask));
        assert_eq!(
            Bar::Cost(Cost::for_text("汉")).clone(),
            Bar::Cost(Cost { chars: 1, tokens: 1 })
        );
        assert_eq!(Bar::Note("图片".into()).clone(), Bar::Note("图片".into()));
    }

    /// Desk#73：上传状态机的两档进度 + 三条出口。取消锚（`generation`）不许让
    /// 迟到的回包写回输入框 —— 那会在用户已经取消之后又冒出一段引用。
    #[test]
    fn upload_progress_and_every_exit_keeps_the_pasted_text() {
        let ask = Ask::new("汉".repeat(3000)).unwrap();
        let text = ask.text.clone();
        let mut up = Upload::begin(ask, "pasted.txt".into(), 7);
        assert_eq!(up.phase, UploadPhase::Preparing);
        assert!(up.line().contains("正在整理附件"));
        up.sending(7);
        assert_eq!(up.phase, UploadPhase::Sending);
        assert!(up.line().contains("3,000 字 / 9,000 字节"));
        // 代号不对的进度一律忽略。
        up.sending(8);
        assert_eq!(up.phase, UploadPhase::Sending); // 没退回 Preparing，也没别的副作用

        // 成功：原文 + 引用都写回（不许吞粘贴内容），引用格式钉死。
        match up.clone().finish(7, "r-12", "") {
            UploadOutcome::Succeeded { text: out, reference } => {
                assert_eq!(reference, "resource #r-12 pasted.txt");
                assert_eq!(out, format!("{text}\nresource #r-12 pasted.txt"));
            }
            other => panic!("成功该带回引用：{other:?}"),
        }
        // 失败：原文还回，气泡里不许有引用。
        match up.clone().failed(7) {
            UploadOutcome::Reverted { text: out } => assert_eq!(out, text),
            other => panic!("失败该还回原文：{other:?}"),
        }
        // 取消之后迟到的回包：Stale，什么都不做。
        assert_eq!(up.clone().finish(8, "r-12", ""), UploadOutcome::Stale);
        assert_eq!(up.failed(8), UploadOutcome::Stale);
    }

    /// 结构断言：`paste_button` 是**唯一**挂 `on_click` 的地方，且只在
    /// `when_some(pending, …)` 里挂 —— 灰掉的按钮没有 handler 可跑。
    /// 改渲染时若在别处另挂一个点击（比如给「转附件」硬塞 handler），这条会红。
    #[test]
    fn disabled_paste_button_has_no_click_handler() {
        let src = include_str!("attachments.rs");
        let body = src
            .split("fn paste_button(")
            .nth(1)
            .expect("选择条的按钮有唯一渲染入口")
            .split("\n}\n")
            .next()
            .expect("函数体闭合");
        assert_eq!(
            body.matches("on_click").count(),
            1,
            "`paste_button` 里只许有一处 `on_click`（在 `when_some(pending, …)` 内）"
        );
        assert!(
            body.contains("when_some(pending"),
            "点击必须由 `pending` 决定：`None` = 灰且按不动"
        );
        assert!(
            body.contains(".when(enabled, |el| el.cursor_pointer())"),
            "只有能按的那颗才画可点光标"
        );
        // 判定只有一处：`hot()` 不许在渲染里被再实现一遍。
        assert!(body.contains("let enabled = pending.is_some()"));
    }
}

