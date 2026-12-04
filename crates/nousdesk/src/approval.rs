//! Desk-A3（#82）：审批中心与 signal 投递 —— **本地状态机**。
//!
//! 「工具正在等外部世界」是一条 durable 状态（引擎里是 `pi.tool` 任务的 `sleeping`
//! phase + 一个等待键），不是一张永远 running 的卡。本模块做三件事：
//!
//! 1. **发现**：待审批 / 待输入只能从**引擎快照**归账（`tasks[].state.signals` +
//!    `signals[]` + `live.tools[]` + 任务 `checkpoint`），**不扫任务文本猜、不扫命令猜**
//!    ——「什么命令危险」是 `beforeTool` 扩展的职责，不是桌面的。
//! 2. **值域**：一条等待键能不能答、答什么形状，只看两样东西 ——
//!    等待键自带 JSON Schema（引擎给的），或 `capabilities.agent.features.approvals`
//!    声明（审批形态 `{"allow": bool}`）。**两样都没有 = 只读诊断，不伪造按钮**。
//! 3. **投递**：[`ApprovalCenter::submit`] 产出一次 [`SignalDelivery`]（哑计划，UI/tokio
//!    拿去打 `POST /v1/tasks/:id/signal`），[`ApprovalCenter::on_receipt`] 把引擎的五个
//!    结果原样落成相位。**结果只以引擎回执为准**：网络错是「没送达」，不是成功；
//!    `duplicate` 是「值到了」（幂等命中），`closed` / `not_found` 迟到不生效。
//!
//! 本模块是纯 reducer：不碰 IO、不碰 GPUI、不读墙钟（`now_ms` 由调用方递进来，
//! deadline 只格式化 / 倒计时，**不改本地状态**）。
//!
//! 与 Desk-A1（#80）的关系：本模块不存任务状态，只读同一份 `SnapshotState`；
//! 快照是替换基线 —— 一条 gate 从快照里消失就是引擎说它不在等了，旧卡进
//! [`GatePhase::Consumed`] / [`GatePhase::Gone`]，迟到点击由 [`SubmitError`] 拦住。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use nous_engine::types::Session;
use nous_engine::{Capabilities, Signal, SignalError, SignalReceipt, SignalResult};

use crate::capability::{Feature, Gate};
use crate::live::{SnapshotState, ToolRun};

/// 引擎 fail-closed 时给的人文前缀（Nous `tasks::hooks::APPROVAL_UNAVAILABLE`，
/// 上游明说这条前缀「判据里 `grep -F` 命中」）。
pub const APPROVAL_UNAVAILABLE: &str = "审批扩展不可用";
/// 引擎给 fail-closed gate 决策打的机器码（`wire.md` 诊断码表里的那一条）。
pub const GATE_UNAVAILABLE_CODE: &str = "gate_unavailable";
/// 最近结算的 gate 留几条给界面看（「已批准 / 已拒绝 / 已过期」是票面要求的七态）。
/// **这不是真相**：真相在引擎盘上；这里只解释「本窗口做过什么 / 这条怎么没的」。
pub const SETTLED_KEEP: usize = 16;

// ── 值域：一条等待键允许回答什么 ────────────────────────────────────

/// 一条等待键的值域。**没有值域就不画按钮**（票点 9：不认识的 schema 不伪造按钮）。
#[derive(Debug, Clone, PartialEq)]
pub enum ValueDomain {
    /// 审批形态：`{"allow": true}` / `{"allow": false}`。
    ///
    /// 依据是 `capabilities.agent.features.approvals == true`（引擎自称支持审批交互）
    /// 与引擎自己那份 faux 审批场景里落库的值 `{allow:true}`
    /// （`crates/nous-engine/tests/fixtures/agent/approval.json` 的 memo）。
    /// **取反悔点见 `decisions.md`**：哪天契约给审批值域一个正式 schema，这条要删。
    Approval,
    /// 等待键自带 JSON Schema，按它出表单。
    Form(FormPlan),
}

impl ValueDomain {
    /// 这次回答的值合不合值域。合 → `Ok(())`，不合 → 一句人话（保留用户输入修正）。
    pub fn check(&self, value: &Value) -> Result<(), String> {
        match self {
            Self::Approval => match value.get("allow") {
                Some(Value::Bool(_)) => Ok(()),
                Some(_) => Err("审批答案的 allow 必须是布尔值".to_string()),
                None => Err("审批答案必须带 allow".to_string()),
            },
            Self::Form(plan) => plan.check(value),
        }
    }
}

/// 从等待键的 JSON Schema 推出来的表单。
///
/// **只认这几种叶子**：`boolean` / `string`（含 `enum`）/ `number` / `integer`，
/// 顶层必须是 `object`、字段都是必填里的那几个。认不出来（嵌套对象、数组、
/// `oneOf`、`$ref`…）就 [`FormPlan::from_schema`] 回 `None` → 这条键退化成只读诊断。
/// 宁可少画一个控件，也不画一个「看起来很懂」的假表单。
#[derive(Debug, Clone, PartialEq)]
pub struct FormPlan {
    /// 引擎给的原文（原样留给日志 / 以后按需展示）。
    pub schema: Value,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub name: String,
    pub kind: FieldKind,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Bool,
    /// `string` + `enum`：明确选项，不做自由输入。
    Choice(Vec<String>),
    Text,
    Number,
}

impl FormPlan {
    /// 认得出就给出表单；认不出回 `None`（调用方按只读处理）。
    pub fn from_schema(schema: &Value) -> Option<Self> {
        let object = schema.as_object()?;
        if object.get("type").and_then(Value::as_str) != Some("object") {
            return None;
        }
        let properties = object.get("properties")?.as_object()?;
        let required: BTreeSet<&str> = object
            .get("required")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .collect::<BTreeSet<&str>>()
            })
            .unwrap_or_default();
        // 必填字段没在 `properties` 里声明 = 这份 schema 我们读不全 → 不画。
        if !required.iter().all(|name| properties.contains_key(*name)) {
            return None;
        }
        let mut fields = Vec::with_capacity(properties.len());
        for (name, spec) in properties {
            let kind = field_kind(spec)?;
            fields.push(FormField {
                name: name.clone(),
                kind,
                required: required.contains(name.as_str()),
            });
        }
        Some(Self {
            schema: schema.clone(),
            fields,
        })
    }

    /// 值合不合这份表单（**只校验本模块认得的那些**：必填、类型、枚举）。
    pub fn check(&self, value: &Value) -> Result<(), String> {
        let Some(object) = value.as_object() else {
            return Err("答案必须是 JSON 对象".to_string());
        };
        for field in &self.fields {
            let Some(got) = object.get(&field.name) else {
                if field.required {
                    return Err(format!("缺少必填字段 {}", field.name));
                }
                continue;
            };
            field.kind.check(&field.name, got)?;
        }
        Ok(())
    }
}

impl FieldKind {
    fn check(&self, name: &str, value: &Value) -> Result<(), String> {
        match self {
            Self::Bool if value.is_boolean() => Ok(()),
            Self::Bool => Err(format!("{name} 必须是布尔值")),
            Self::Choice(options) => match value.as_str() {
                Some(text) if options.iter().any(|option| option == text) => Ok(()),
                Some(text) => Err(format!("{name} 的值 {text} 不在选项里")),
                None => Err(format!("{name} 必须是字符串")),
            },
            Self::Text if value.is_string() => Ok(()),
            Self::Text => Err(format!("{name} 必须是字符串")),
            Self::Number if value.is_number() => Ok(()),
            Self::Number => Err(format!("{name} 必须是数字")),
        }
    }

    /// 认不出来的类型（嵌套对象 / 数组 / `$ref` …）→ `None`。
    fn from_schema(spec: &Value) -> Option<Self> {
        let object = spec.as_object()?;
        match object.get("type").and_then(Value::as_str)? {
            "boolean" => Some(Self::Bool),
            "string" => match object.get("enum").and_then(Value::as_array) {
                Some(options) => {
                    let options = options
                        .iter()
                        .map(Value::as_str)
                        .collect::<Option<Vec<&str>>>()?;
                    Some(Self::Choice(options.iter().map(|s| s.to_string()).collect()))
                }
                None => Some(Self::Text),
            },
            "number" | "integer" => Some(Self::Number),
            _ => None,
        }
    }
}

fn field_kind(spec: &Value) -> Option<FieldKind> {
    FieldKind::from_schema(spec)
}

// ── 一条 gate 的身份与现场 ────────────────────────────────────────

/// gate 的 durable 身份 + **绑定参数的指纹**（票点 6：参数变了旧答案不能复用）。
///
/// `(taskId, signal, version, key)` 是引擎侧幂等锚 `(signal, key, version)` 加它的
/// 宿主任务；`fingerprint` 不是引擎的字段，是「这次审批看到的是哪一版参数」的本地指纹
/// —— 同一个 key 在参数被 `beforeTool` 改写后重审时，指纹不同 = 另一条 gate。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct GateKey {
    pub task_id: i64,
    pub signal: String,
    pub version: i64,
    pub key: String,
    pub fingerprint: String,
}

/// 一条 waiting key 的现场（全部来自快照，一个字不猜）。
#[derive(Debug, Clone, PartialEq)]
pub struct GateRequest {
    pub session_id: Option<i64>,
    pub task_id: i64,
    /// 发起这次调用的槽（`live.tools[]` / `live.nestedTools[]` 的 `callId`）。
    pub call_id: Option<String>,
    pub tool_name: Option<String>,
    /// 实际执行的实参（`beforeTool` 改写之后；审批要核对的是这一份）。
    pub final_arguments: Option<Value>,
    /// 模型原参数（assistant 的 toolcall 块）。参数被改过时两者不同 —— 可辨。
    pub model_arguments: Option<Value>,
    pub signal: String,
    pub version: i64,
    pub key: String,
    /// 引擎的 deadline（epoch ms）。客户端只格式化 / 倒计时，不改任务状态。
    pub deadline: Option<i64>,
    /// 值已到、任务还没消费（early signal / 别的窗口已答）。
    pub arrived: bool,
    /// `pi.tool` + `checkpoint.phase == "call"` = 工具门的重跑现场（审批最常见的形态）。
    pub tool_gate: bool,
    /// 值域（`None` = 只读诊断）。
    pub domain: Option<ValueDomain>,
    /// 来源扩展。**当前契约不给这个字段**：能从等待键 / checkpoint / 任务 input 的
    /// `extension` 键读到就读，读不到就是 `None`（界面如实显示「未知」）。
    pub source_extension: Option<String>,
    /// 等待键自带的 schema 原文（投递时原样带上，引擎按它校验 —— 客户端不校验业务）。
    pub schema: Option<Value>,
}

impl GateRequest {
    pub fn identity(&self) -> GateKey {
        GateKey {
            task_id: self.task_id,
            signal: self.signal.clone(),
            version: self.version,
            key: self.key.clone(),
            fingerprint: fingerprint(self.final_arguments.as_ref()),
        }
    }

    /// 参数被 `beforeTool` 改过（审批前后可辨 —— 票点「审批前/后参数不同可辨」）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn arguments_replaced(&self) -> bool {
        matches!((&self.model_arguments, &self.final_arguments), (Some(model), Some(final_)) if model != final_)
    }

    /// 离 deadline 还有多久（毫秒）。`None` = 引擎没给 deadline，或已经过了。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn remaining_ms(&self, now_ms: i64) -> Option<i64> {
        self.deadline
            .map(|deadline| deadline.saturating_sub(now_ms))
            .filter(|left| *left > 0)
    }

    /// deadline 的一句话。**只是显示**：本地墙钟过了不改任务状态（票点 7），
    /// 是不是真过期由引擎回执 / 快照说了算。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn deadline_text(&self, now_ms: i64) -> Option<String> {
        self.deadline?;
        match self.remaining_ms(now_ms) {
            Some(left) => Some(format!("还剩 {}", human_duration(left))),
            None => Some("已到截止（以引擎回执为准）".to_string()),
        }
    }
}

/// 本地重试 / 日志的关联 id。**引擎侧的幂等锚是 `(signal, key, version)`** —— 这条
/// 端点没有 `requestId` 字段，所以别把它当引擎的锚说。
fn new_request_id(identity: &GateKey) -> String {
    format!(
        "gate-{}-{}-{}-{}",
        identity.task_id,
        fingerprint(Some(&json!(identity.signal))),
        fingerprint(Some(&json!(identity.key))),
        identity.version
    )
}

/// 参数指纹（FNV-1a，64 位，16 进制）。`serde_json::Map` 默认按键排序，
/// 所以同一份参数序列化逐字节相同 —— 指纹稳定，不需要额外规范化。
fn fingerprint(value: Option<&Value>) -> String {
    let text = value
        .map(serde_json::to_string)
        .and_then(Result::ok)
        .unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "审批中心 UI：deadline 倒计时文案（demo 定案后消费）")
)]
fn human_duration(ms: i64) -> String {
    let seconds = ms / 1000;
    let (days, hours, minutes) = (seconds / 86_400, seconds % 86_400 / 3_600, seconds % 3_600 / 60);
    if days > 0 {
        format!("{days} 天 {hours} 小时")
    } else if hours > 0 {
        format!("{hours} 小时 {minutes} 分")
    } else if minutes > 0 {
        format!("{minutes} 分")
    } else {
        format!("{} 秒", seconds.max(0))
    }
}

// ── 相位（票面七态 + 两个「没送出去」的分身）────────────────────────

/// 一条 gate 此刻的相位。**进入终态只能靠引擎回执或快照**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatePhase {
    /// 待批：等用户回答（唯一可答的相位之一）。
    Pending,
    /// 看得见、但没有值域（没 schema 也没声明 approvals）：只读诊断，不画按钮。
    ReadOnly,
    /// 值已到、任务还没消费：**不是本窗口投的**（另一个窗口 / 触发器 / 早到）。
    Arrived,
    /// 提交中：防连点（结果只等引擎回执）。
    Submitting,
    /// 引擎 durable 接收 —— **不等同于工具已经完成**。
    Delivered,
    /// 同一个 `(signal, key)` 同一版本已经投过：幂等命中，值到了。
    Duplicate,
    /// 值不合 schema：保留用户输入供修正。
    Invalid,
    /// 任务已收场（终态 / abort）或 deadline 先到：迟到回答不生效。
    Closed,
    /// 没这条任务（原样说明，不当成功）。
    NotFound,
    /// 没送达（网络 / 5xx / 401 / 看不懂的回包）：**不是成功**，可重试。
    Undelivered,
    /// 任务消费掉了这个等待键（本窗口的答案生效了）。
    Consumed,
    /// 等待键从快照里消失了，但不是本窗口答的（别处作答 / 任务收场 / 过期）。
    Gone,
}

impl GatePhase {
    /// 能按键回答吗（点击与键盘 Action 走同一个判定 —— 票面「与点击同拦」）。
    pub fn answerable(self) -> bool {
        matches!(self, Self::Pending | Self::Undelivered | Self::Invalid)
    }

    /// 还是「待办」吗（通知 / 徽标 / 其它会话指示的判据）。
    pub fn is_open(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::ReadOnly | Self::Arrived | Self::Submitting
        )
    }

    /// 相位短标签（卡片角标）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "待批",
            Self::ReadOnly => "只读",
            Self::Arrived => "已到待唤醒",
            Self::Submitting => "提交中",
            Self::Delivered => "已送达",
            Self::Duplicate => "已有答案",
            Self::Invalid => "值不合 schema",
            Self::Closed => "已收场",
            Self::NotFound => "任务不存在",
            Self::Undelivered => "没送达",
            Self::Consumed => "已结算",
            Self::Gone => "不再等待",
        }
    }

    /// 相位的一句话。**每种说自己的话** —— 不把五种结果压成「成功 / 失败」。
    pub fn detail(self) -> &'static str {
        match self {
            Self::Pending => "工具停在这里等你回答；批不批由你决定，引擎不会替你答",
            Self::ReadOnly => "看得见这次等待，但引擎没给值域 —— 只读诊断，不给按钮",
            Self::Arrived => "答案已经到引擎了，任务还没消费它（可能来自另一个窗口）",
            Self::Submitting => "已经发出去了，等引擎回执（不重复发）",
            Self::Delivered => "引擎已 durable 接收 —— 这不等同于工具已经跑完",
            Self::Duplicate => "这个 key 已经有同一版本的答案了：不会再叫醒它第二次",
            Self::Invalid => "值不合 schema：改一处再发，引擎不会收",
            Self::Closed => "任务已经收场（终态 / abort / deadline 先到）—— 迟到的回答不会生效",
            Self::NotFound => "引擎里没有这条任务（它可能已经被清掉了）",
            Self::Undelivered => "没送达：网络 / 服务端故障，回答还在你手上，可以重试",
            Self::Consumed => "任务已经消费掉这个等待键，这条审批结算完成",
            Self::Gone => "等待键从引擎快照里消失了（别处作答 / 任务收场 / 过期）",
        }
    }
}

/// 一条 gate 的展示项。
#[derive(Debug, Clone, PartialEq)]
pub struct GateItem {
    pub request: GateRequest,
    pub phase: GatePhase,
    /// 最后一句话说全（回执原文 / 只读理由 / 引擎错文）。
    pub detail: Option<String>,
    /// 保留的用户输入（`invalid` / `undelivered` 时按它回填，别让人重打一遍）。
    pub draft: Option<Value>,
}

impl GateItem {
    pub fn identity(&self) -> GateKey {
        self.request.identity()
    }
}

// ── 投递计划与回执 ──────────────────────────────────────────────

/// 一次 signal 投递的计划（哑的：UI/tokio 拿去打 `POST /v1/tasks/:id/signal`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SignalDelivery {
    /// 本地关联 id（日志 / 界面把回执对回哪一次点击）。
    ///
    /// **不是引擎的幂等锚**：这条端点没有 `requestId` 字段，引擎的锚是
    /// `(signal, key, version)` —— 同 key 同版本重投回 `duplicate`。
    pub request_id: String,
    pub identity: GateKey,
    pub session_id: Option<i64>,
    pub task_id: i64,
    pub signal: String,
    pub version: i64,
    pub key: String,
    pub value: Value,
    /// 等待键自带的 schema（给了就由引擎校验 —— 客户端不校验业务规则）。
    pub schema: Option<Value>,
}

impl SignalDelivery {
    /// 请求体的形状（与 `wire.md` 逐键对齐；测试钉这里，HTTP 层不另拼一份）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn body(&self) -> Value {
        let mut body = json!({
            "signal": self.signal,
            "version": self.version,
            "key": self.key,
            "value": self.value,
        });
        if let Some(schema) = &self.schema {
            body["schema"] = schema.clone();
        }
        body
    }
}

/// 提交被本地拦下的原因（**点击与键盘 Action 都走 `submit`，所以两条路一起拦**）。
#[derive(Debug, Clone, PartialEq)]
pub enum SubmitError {
    /// 快照里没有这条 gate（已经收场 / 参数变了 / 切了会话）。
    UnknownGate,
    /// 相位不允许（已答 / 提交中 / 只读）。
    NotOpen(GatePhase),
    /// 没有值域（不许伪造按钮背后的动作）。
    NoDomain,
    /// 值不合值域（保留输入）。
    BadValue(String),
}

/// 引擎回执落成相位后的五种结果（`wire.md` 那张表 + 一条「没送出去」）。
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "审批中心投递回执（demo 定案后由 HTTP 结果构造）")
)]
pub enum ReceiptOutcome {
    Delivered,
    Duplicate,
    Invalid(String),
    Closed(String),
    NotFound(String),
    /// 网络 / 5xx / 401 / 看不懂的回包：**不是成功**，可重试。
    Undelivered(String),
}

impl ReceiptOutcome {
    /// `/v1` 回包 → 相位。`404` 永远不是成功（`坑.md` 98）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn from_result(result: Result<SignalReceipt, SignalError>) -> Self {
        match result {
            Ok(receipt) => match receipt.outcome() {
                Some(SignalResult::Delivered) => Self::Delivered,
                Some(SignalResult::Duplicate) => Self::Duplicate,
                Some(SignalResult::Invalid) => Self::Invalid(receipt.result.clone()),
                Some(SignalResult::Closed) => Self::Closed(receipt.result.clone()),
                Some(SignalResult::NotFound) => Self::NotFound(receipt.result.clone()),
                // 引擎说了个我们不懂的话：不猜成成功（`#79` 的同一条纪律）。
                None => Self::Undelivered(format!(
                    "引擎给了不认识的结果：{}",
                    receipt.result
                )),
            },
            Err(error) => {
                let outcome = match &error {
                    SignalError::Engine { result, .. } => {
                        result.as_deref().and_then(SignalResult::parse)
                    }
                    _ => None,
                };
                match outcome {
                    Some(SignalResult::Delivered) => Self::Delivered,
                    Some(SignalResult::Duplicate) => Self::Duplicate,
                    Some(SignalResult::Invalid) => Self::Invalid(error.to_string()),
                    Some(SignalResult::Closed) => Self::Closed(error.to_string()),
                    Some(SignalResult::NotFound) => Self::NotFound(error.to_string()),
                    _ => Self::Undelivered(error.to_string()),
                }
            }
        }
    }

    pub fn phase(&self) -> GatePhase {
        match self {
            Self::Delivered => GatePhase::Delivered,
            Self::Duplicate => GatePhase::Duplicate,
            Self::Invalid(_) => GatePhase::Invalid,
            Self::Closed(_) => GatePhase::Closed,
            Self::NotFound(_) => GatePhase::NotFound,
            Self::Undelivered(_) => GatePhase::Undelivered,
        }
    }

    pub fn detail(&self) -> Option<String> {
        match self {
            Self::Delivered | Self::Duplicate => None,
            Self::Invalid(text) | Self::Closed(text) | Self::NotFound(text)
            | Self::Undelivered(text) => Some(text.clone()),
        }
    }
}

// ── 能力门（唯一判定在 capability.rs）────────────────────────────────

/// 审批中心消费的两条能力声明 + **引擎给的原话**（灰按钮的理由只从引擎来）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignalPolicy {
    /// `agent.features.signals`：这条投递端点能不能用。
    pub signals: bool,
    /// `agent.features.approvals`：引擎自称支持审批交互（审批值域的凭据）。
    pub approvals: bool,
    pub signals_reason: Option<String>,
    pub approvals_reason: Option<String>,
}

impl SignalPolicy {
    /// 能力表 → 策略。判定走 [`crate::capability::agent_gate`] 一处，这里不另判一次。
    pub fn from_caps(caps: Option<&Capabilities>) -> Self {
        let Some(caps) = caps else {
            // 能力还没探到：**当作不可答**（fail-closed）。探到之后再翻。
            return Self {
                signals: false,
                approvals: false,
                signals_reason: Some("还没读到引擎能力（连接中）—— 暂时只读".to_string()),
                approvals_reason: None,
            };
        };
        let enabled = |feature: Feature| matches!(crate::capability::agent_gate(caps, feature), Gate::Enabled);
        let reason = |feature: Feature| crate::capability::agent_gate_reason(caps, feature);
        Self {
            signals: enabled(Feature::Signals),
            approvals: enabled(Feature::Approvals),
            signals_reason: reason(Feature::Signals),
            approvals_reason: reason(Feature::Approvals),
        }
    }

    /// 能投递 signal 吗。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn can_deliver(&self) -> bool {
        self.signals
    }
}

// ── fail-closed 拒绝（扩展熔断 / PROTOCOL 不兼容）────────────────────

/// 一条 fail-closed 的拒绝：引擎在 `beforeTool` 上挡住了工具（诊断码 / 固定文案）。
///
/// **没有「仍然执行」的按钮** —— 票点 8 的硬边界。这条只读、只解释。
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub task_id: Option<i64>,
    pub call_id: String,
    pub tool_name: String,
    pub code: Option<String>,
    pub message: String,
}

/// 一条通知（桌面通知 / 徽标的数据层；**重复事件不重复轰炸**）。
#[derive(Debug, Clone, PartialEq)]
pub struct Announcement {
    pub identity: GateKey,
    pub kind: AnnounceKind,
    pub tool_name: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnounceKind {
    /// 新出现一条待办。
    Appeared,
    /// 一条待办结算了（消费 / 不再等待 / 收场）。
    Settled,
}

#[derive(Debug, Clone)]
struct AnswerRecord {
    request_id: String,
    phase: GatePhase,
    value: Value,
    detail: Option<String>,
}

/// 审批中心。一份 `Live`（一条会话）一份 —— 切会话换 `Live`，不跨会话串账。
#[derive(Debug, Default)]
pub struct ApprovalCenter {
    session_id: Option<i64>,
    policy: SignalPolicy,
    /// 当前快照里在场的 gate（含 read-only 与已答待唤醒的）。
    items: Vec<GateItem>,
    /// 本窗口的投递记录（按 gate 身份，含参数指纹）。Desk 重启即丢 —— 真相在引擎盘上。
    answers: BTreeMap<GateKey, AnswerRecord>,
    /// 最近结算、快照里已经没有的 gate（七态里「已批准 / 已拒绝 / 已过期」看这里）。
    settled: Vec<GateItem>,
    /// fail-closed 的拒绝（工具卡上的诊断归出来的）。
    refusals: Vec<Refusal>,
    /// 已通知过的身份（重复快照不重复弹）。
    announced: BTreeSet<GateKey>,
    /// 已通知过结算的身份。
    settled_announced: BTreeSet<GateKey>,
    announcements: Vec<Announcement>,
}

/// 审批中心的只读视图（`Drained` 里只在**变了**时克隆一次；判据 10：不每 16ms 全量复制）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApprovalView {
    /// 在场 gate（含只读 / 已到待唤醒 / 已经答过的）。
    pub pending: Vec<GateItem>,
    /// 最近结算、快照里已经不在场的（七态里的「已批准 / 已拒绝 / 已过期」看这里）。
    pub settled: Vec<GateItem>,
    /// fail-closed 的拒绝（只读，没有 override）。
    pub refusals: Vec<Refusal>,
    /// 这一帧新出现的 / 结算的通知（取走不重复）。
    pub announcements: Vec<Announcement>,
}

impl ApprovalView {
    /// 等回答的条数（角标）。
    pub fn answerable(&self) -> usize {
        self.pending
            .iter()
            .filter(|item| item.phase.answerable())
            .count()
    }

    /// 有没有待办（通知 / 标题栏徽标的判据）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn has_open(&self) -> bool {
        self.pending.iter().any(|item| item.phase.is_open())
    }
}

impl ApprovalCenter {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn new() -> Self {
        Self::default()
    }

    /// 只读视图 + 取走通知（16ms 合帧取一次）。
    pub fn view(&mut self) -> ApprovalView {
        ApprovalView {
            pending: self.items.clone(),
            settled: self.settled.clone(),
            refusals: self.refusals.clone(),
            announcements: self.take_announcements(),
        }
    }

    /// 能力表变了（开机 / 重探 / 扩展 reload）。变了才返回 true。
    ///
    /// 在场 gate 的「能不能答」当场重判（`ReadOnly ⇄ Pending`），**不碰**已经答过的 /
    /// 值已到的 / 提交中的 —— 能力表翻页不许把一条已经送到引擎的答案改回「待批」。
    pub fn set_policy(&mut self, policy: SignalPolicy) -> bool {
        if self.policy == policy {
            return false;
        }
        self.policy = policy;
        for item in &mut self.items {
            if item.request.arrived || self.answers.contains_key(&item.identity()) {
                continue;
            }
            let (domain, detail) = domain_for(
                &self.policy,
                item.request.schema.as_ref(),
                item.request.tool_gate,
            );
            let answerable = domain.is_some();
            item.request.domain = domain;
            if answerable {
                item.phase = GatePhase::Pending;
                item.detail = None;
            } else {
                item.phase = GatePhase::ReadOnly;
                item.detail = Some(detail);
            }
        }
        true
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn items(&self) -> &[GateItem] {
        &self.items
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }

    /// **等用户动手**的条数（角标 / 徽标）。只读（没值域）与已到待唤醒都不算：
    /// 前者按不动，后者已经有人答过了 —— 数进来就是骗人。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn pending_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.phase.answerable())
            .count()
    }

    /// 取走攒下的通知（16ms 合帧取走一次，不重复弹）。
    pub fn take_announcements(&mut self) -> Vec<Announcement> {
        std::mem::take(&mut self.announcements)
    }

    /// 一条 gate 此刻的相位（找不到回 `None`，不猜）。
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
    pub fn phase_of(&self, identity: &GateKey) -> Option<GatePhase> {
        self.items
            .iter()
            .find(|item| &item.identity() == identity)
            .map(|item| item.phase)
            .or_else(|| {
                self.settled
                    .iter()
                    .find(|item| &item.identity() == identity)
                    .map(|item| item.phase)
            })
    }

    /// 权威快照 → 待办。**整份替换**（不是叠加）：`tasks / signals / tools` 就是基线。
    ///
    /// 返回这份状态有没有变（`Live` 据此决定要不要重画 / 通知）。
    pub fn apply_snapshot(
        &mut self,
        session: Option<i64>,
        snap: &SnapshotState,
        tools: &[ToolRun],
    ) -> bool {
        let before = self.items.clone();
        let before_refusals = self.refusals.clone();
        self.session_id = session;
        self.items = gates_from_snapshot(&self.policy, session, snap, tools);
        // 本地记录盖上去：同一个 gate 身份（含参数指纹）已经有回执的就按回执说。
        for item in &mut self.items {
            if let Some(record) = self.answers.get(&item.identity()) {
                item.phase = record.phase;
                item.detail = record.detail.clone().or(item.detail.take());
                item.draft = Some(record.value.clone());
            }
        }
        self.refusals = refusals_from_tools(tools);
        // 身份排序：deadline 近的在前，其余按任务 id（稳定，不按到达顺序）。
        self.items.sort_by_key(|item| {
            (
                item.request.deadline.unwrap_or(i64::MAX),
                item.request.task_id,
                item.request.key.clone(),
            )
        });
        self.retire_gone(&before);
        self.announce(&before);
        self.items != before || self.refusals != before_refusals
    }

    /// 本窗口的答案结算了 / 引擎没答上来 —— 相位与文案一起换。
    ///
    /// 返回 false = 这条 `request_id` 不认识（迟到的回执 / 已换会话），整条丢。
    pub fn on_receipt(&mut self, request_id: &str, outcome: ReceiptOutcome) -> bool {
        let Some(identity) = self
            .answers
            .iter()
            .find(|(_, record)| record.request_id == request_id)
            .map(|(identity, _)| identity.clone())
        else {
            return false;
        };
        let phase = outcome.phase();
        let detail = outcome.detail();
        if let Some(record) = self.answers.get_mut(&identity) {
            record.phase = phase;
            record.detail = detail.clone();
        }
        let mut touched = false;
        for item in self.items.iter_mut().chain(self.settled.iter_mut()) {
            if item.identity() == identity {
                item.phase = phase;
                item.detail = detail.clone();
                touched = true;
            }
        }
        // 回执说「任务已收场」而快照还没把等待键撤掉：相位照回执说（回执是更硬的事实）。
        touched
    }

    /// 用户按了批准 / 拒绝 / 表单提交 → 一次投递计划。
    ///
    /// **点击与键盘 Action 都走这一条**：判不过就是 `Err`，两条路一起拦（票面
    /// 「键盘 Action 与点击同拦」）。
    pub fn submit(
        &mut self,
        identity: &GateKey,
        value: Value,
    ) -> Result<SignalDelivery, SubmitError> {
        let Some(index) = self
            .items
            .iter()
            .position(|item| &item.identity() == identity)
        else {
            return Err(SubmitError::UnknownGate);
        };
        let item = &self.items[index];
        // 先判值域：只读的那条（没 schema / 没声明）说 `NoDomain` 比「相位不允许」准。
        let Some(domain) = item.request.domain.clone() else {
            return Err(SubmitError::NoDomain);
        };
        if !item.phase.answerable() {
            return Err(SubmitError::NotOpen(item.phase));
        }
        domain.check(&value).map_err(SubmitError::BadValue)?;
        // 重试用同一个 request_id（同一个 gate 身份）；新的一次回答新 id。
        let request_id = self
            .answers
            .get(identity)
            .map(|record| record.request_id.clone())
            .unwrap_or_else(|| new_request_id(identity));
        self.answers.insert(
            identity.clone(),
            AnswerRecord {
                request_id: request_id.clone(),
                phase: GatePhase::Submitting,
                value: value.clone(),
                detail: None,
            },
        );
        let item = &mut self.items[index];
        item.phase = GatePhase::Submitting;
        item.detail = None;
        item.draft = Some(value.clone());
        Ok(SignalDelivery {
            request_id,
            identity: identity.clone(),
            session_id: item.request.session_id,
            task_id: item.request.task_id,
            signal: item.request.signal.clone(),
            version: item.request.version,
            key: item.request.key.clone(),
            value,
            schema: item.request.schema.clone(),
        })
    }

    /// 快照里已经不在场的旧 gate：本窗口答过的 → `Consumed`，别处处理的 → `Gone`。
    fn retire_gone(&mut self, before: &[GateItem]) {
        let present: BTreeSet<GateKey> = self
            .items
            .iter()
            .map(GateItem::identity)
            .chain(self.settled.iter().map(GateItem::identity))
            .collect();
        for item in before {
            let identity = item.identity();
            if present.contains(&identity) {
                continue;
            }
            // 已经结算过的不再进一次（`settled` 里已经有了）。
            if self.settled.iter().any(|old| old.identity() == identity) {
                continue;
            }
            let mut retired = item.clone();
            // 同一个 (task, signal, version, key) 还在场、只是指纹变了 = 参数被改写后重审：
            // 旧答案对新参数不生效，但「已送达」这个回执仍然是真的（票点 6）。
            let superseded = self.items.iter().any(|now| {
                now.request.task_id == identity.task_id
                    && now.request.signal == identity.signal
                    && now.request.version == identity.version
                    && now.request.key == identity.key
            });
            match self.answers.get(&identity) {
                Some(record) if superseded => {
                    retired.phase = record.phase;
                    retired.detail = Some(
                        "参数变了：这次重审要按新参数重新批（旧答案不再生效）".to_string(),
                    );
                }
                // 本窗口答过且引擎接收了：答案被任务取走（或任务已经收场）。
                Some(record)
                    if matches!(record.phase, GatePhase::Delivered | GatePhase::Duplicate) =>
                {
                    retired.phase = GatePhase::Consumed;
                    retired.detail = Some(
                        "这条审批已经结算（答案被任务取走，或任务已经收场）；工具跑没跑完看它的卡"
                            .to_string(),
                    );
                }
                // 提交中 / 没送达：键就没了 —— 不替引擎下结论。
                Some(record) => {
                    retired.phase = record.phase;
                    retired.detail = record.detail.clone();
                }
                None => {
                    retired.phase = GatePhase::Gone;
                    retired.detail = Some(GatePhase::Gone.detail().to_string());
                }
            }
            self.settled.insert(0, retired);
        }
        self.settled.truncate(SETTLED_KEEP);
    }

    /// 通知账：新待办一条，结算一条；身份记过就不再弹（重复事件不重复轰炸）。
    fn announce(&mut self, before: &[GateItem]) {
        let before_open: BTreeSet<GateKey> = before
            .iter()
            .filter(|item| item.phase.is_open())
            .map(GateItem::identity)
            .collect();
        for item in &self.items {
            let identity = item.identity();
            if !item.phase.is_open() {
                continue;
            }
            if self.announced.insert(identity.clone()) {
                self.announcements.push(Announcement {
                    identity,
                    kind: AnnounceKind::Appeared,
                    tool_name: item.request.tool_name.clone(),
                    detail: item.detail.clone(),
                });
            }
        }
        for item in &self.settled {
            let identity = item.identity();
            let was_open = before_open.contains(&identity);
            if item.phase.is_open() || !(was_open || self.announced.contains(&identity)) {
                continue;
            }
            if self.settled_announced.insert(identity.clone()) {
                self.announcements.push(Announcement {
                    identity,
                    kind: AnnounceKind::Settled,
                    tool_name: item.request.tool_name.clone(),
                    detail: item.detail.clone(),
                });
            }
        }
    }
}

// ── 快照 → gate 列表 ────────────────────────────────────────────

/// 一条 waiting key 一条 gate（`tasks[].state.signals` 是唯一的待办来源）。
fn gates_from_snapshot(
    policy: &SignalPolicy,
    session: Option<i64>,
    snap: &SnapshotState,
    tools: &[ToolRun],
) -> Vec<GateItem> {
    let mut gates = Vec::new();
    for task in &snap.tasks {
        let waiting = task.waiting();
        if waiting.is_empty() {
            continue;
        }
        let checkpoint = task
            .state
            .as_ref()
            .and_then(|state| state.checkpoint.as_ref());
        let tool_gate = task.kind.as_deref() == Some("pi.tool")
            && checkpoint
                .and_then(|checkpoint| checkpoint.get("phase"))
                .and_then(Value::as_str)
                == Some("call");
        let slot = tools.iter().find(|run| run.task_id == Some(task.id));
        for key in waiting {
            // 同一个 `(signal, key)` 在 `signals[]` 里可能有两条（引擎的 faux 审批场景就是：
            // 一条「还等着」+ 一条「值已到、没消费」）。**只要有一条说值到了，就是到了** ——
            // 值在 memo 里躺着，任务还没醒，这时候再画一张「待批」就是骗人。
            let mut matched = snap.signals.iter().filter(|signal| {
                signal.signal == key.signal
                    && signal.key == key.key
                    && signal.task_id.is_none_or(|id| id == task.id)
            });
            let first = matched.next();
            let all: Vec<&Signal> = first.into_iter().chain(matched).collect();
            let arrived = all.iter().any(|signal| signal.arrived);
            let schema = all.iter().find_map(|signal| schema_of(signal));
            let (domain, read_only) = domain_for(policy, schema.as_ref(), tool_gate);
            let version = all
                .iter()
                .find_map(|signal| signal.version)
                .unwrap_or(1);
            let deadline = all
                .iter()
                .find_map(|signal| signal.deadline)
                .or_else(|| task.state.as_ref().and_then(|state| state.until));
            let entry = all.first().copied();
            let request = GateRequest {
                session_id: session,
                task_id: task.id,
                call_id: slot.map(|run| run.id.clone()),
                tool_name: slot.map(|run| run.name.clone()),
                final_arguments: slot.and_then(|run| run.arguments.clone()),
                model_arguments: slot.and_then(|run| run.model_arguments.clone()),
                signal: key.signal.clone(),
                version,
                key: key.key.clone(),
                deadline,
                arrived,
                tool_gate,
                domain,
                source_extension: source_extension_of(task.input.as_ref(), checkpoint, entry),
                schema,
            };
            let (phase, detail) = if request.arrived {
                (GatePhase::Arrived, None)
            } else if request.domain.is_some() {
                (GatePhase::Pending, None)
            } else {
                (GatePhase::ReadOnly, Some(read_only))
            };
            gates.push(GateItem {
                request,
                phase,
                detail,
                draft: None,
            });
        }
    }
    gates
}

fn schema_of(signal: &Signal) -> Option<Value> {
    signal
        .extra
        .get("schema")
        .filter(|schema| schema.is_object())
        .cloned()
}

/// 值域：**等待键自带的 schema 优先**（引擎自己给的值域），其次审批声明
/// （工具门 + `agent.features.approvals`）。都没有 → `(None, 只读理由)`。
fn domain_for(
    policy: &SignalPolicy,
    schema: Option<&Value>,
    tool_gate: bool,
) -> (Option<ValueDomain>, String) {
    if !policy.signals {
        return (None, read_only_reason(policy, false));
    }
    if let Some(schema) = schema {
        return match FormPlan::from_schema(schema) {
            Some(plan) => (Some(ValueDomain::Form(plan)), String::new()),
            // 认不出的 schema 不伪造按钮（票点 9）。
            None => (None, read_only_reason(policy, true)),
        };
    }
    if tool_gate && policy.approvals {
        return (Some(ValueDomain::Approval), String::new());
    }
    (None, read_only_reason(policy, false))
}

fn read_only_reason(policy: &SignalPolicy, schema_unreadable: bool) -> String {
    if !policy.signals {
        return policy
            .signals_reason
            .clone()
            .unwrap_or_else(|| "服务端未声明 signal 投递，只能只读诊断".to_string());
    }
    if schema_unreadable {
        return "这条等待键的 schema 我们认不出来 —— 只读诊断，不伪造按钮".to_string();
    }
    if !policy.approvals {
        return policy
            .approvals_reason
            .clone()
            .unwrap_or_else(|| "服务端未声明审批能力，只能只读诊断".to_string());
    }
    "引擎没有给这条等待键的值域（没有 schema），只能只读诊断".to_string()
}

/// 来源扩展：契约现在不给这个字段，能读到 `extension` 就读（等待键 extra /
/// checkpoint / 任务 input），读不到就是 `None`，界面如实显示「未知」。
fn source_extension_of(
    input: Option<&Value>,
    checkpoint: Option<&Value>,
    signal: Option<&Signal>,
) -> Option<String> {
    let pick = |value: Option<&Value>| {
        value
            .and_then(|value| value.get("extension"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let pick_map = |extra: &std::collections::HashMap<String, Value>| {
        extra
            .get("extension")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    signal
        .and_then(|signal| pick_map(&signal.extra))
        .or_else(|| pick(checkpoint))
        .or_else(|| pick(input))
}

/// fail-closed 的拒绝：工具卡上的错误诊断里带 `gate_unavailable` 码，或文案是引擎
/// 那条固定前缀（`审批扩展不可用…`）。**只读、不给「仍然执行」**（票点 8）。
fn refusals_from_tools(tools: &[ToolRun]) -> Vec<Refusal> {
    let mut refusals: Vec<Refusal> = Vec::new();
    for run in tools {
        let Some(diagnostic) = run.diagnostics.iter().find(|diagnostic| {
            diagnostic.code.as_deref() == Some(GATE_UNAVAILABLE_CODE)
                || diagnostic.message.starts_with(APPROVAL_UNAVAILABLE)
        }) else {
            continue;
        };
        if refusals.iter().any(|known| known.call_id == run.id) {
            continue;
        }
        refusals.push(Refusal {
            task_id: run.task_id,
            call_id: run.id.clone(),
            tool_name: run.name.clone(),
            code: diagnostic.code.clone(),
            message: diagnostic.message.clone(),
        });
    }
    refusals
}

// ── 其它会话的待办指示 ────────────────────────────────────────────

/// 其它会话里「有任务在等外部输入」的那些（会话 id）。
///
/// 依据只有 `GET /v1/sessions` 的 `busy`（引擎算好：最近一条非终态任务的 status）。
/// `sleeping` / `waiting` 就是「睡在一个 signal 键上 / 等别的任务」——
/// **这只能说「这条会话在等外部输入」，说不了「它在等审批」**：跨会话没有
/// 等待键的读面（没有 `GET /v1/tasks`）。指示的措辞必须照这个粒度说
/// （`decisions.md` 2026-12-04）。
#[cfg_attr(
        not(test),
        expect(dead_code, reason = "审批中心 UI（demo/desk-a3-approval 定案后消费）")
    )]
pub fn other_sessions_waiting(sessions: &[Session], current: Option<i64>) -> Vec<i64> {
    sessions
        .iter()
        .filter(|session| Some(session.id) != current)
        .filter(|session| {
            matches!(
                session.busy.as_ref().and_then(Value::as_str),
                Some("sleeping") | Some("waiting")
            )
        })
        .map(|session| session.id)
        .collect()
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use nous_engine::sse::{Task, TaskState, WaitingSignal};
    use nous_engine::{Live, Signal};

    fn parked_task(task_id: i64, signal: &str, key: &str, until: Option<i64>) -> Task {
        Task {
            id: task_id,
            kind: Some("pi.tool".to_string()),
            input: Some(json!({ "arguments": { "command": "rm -rf build" } })),
            state: Some(TaskState {
                status: Some("sleeping".to_string()),
                until,
                signals: vec![WaitingSignal {
                    signal: signal.to_string(),
                    key: key.to_string(),
                    extra: Default::default(),
                }],
                checkpoint: Some(json!({ "phase": "call" })),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn waiting(signal: &str, key: &str, arrived: bool, version: Option<i64>) -> Signal {
        Signal {
            task_id: None,
            signal: signal.to_string(),
            key: key.to_string(),
            version,
            deadline: None,
            arrived,
            extra: Default::default(),
        }
    }

    fn snapshot(tasks: Vec<Task>, signals: Vec<Signal>) -> SnapshotState {
        SnapshotState {
            live: Live::default(),
            tasks,
            signals,
            ..Default::default()
        }
    }

    fn approved_policy() -> SignalPolicy {
        SignalPolicy {
            signals: true,
            approvals: true,
            signals_reason: None,
            approvals_reason: None,
        }
    }

    fn tool_for(task_id: i64, model: Option<Value>) -> Vec<ToolRun> {
        vec![ToolRun {
            id: "call-approve".to_string(),
            name: "bash".to_string(),
            status: "sleeping".to_string(),
            task_id: Some(task_id),
            model_arguments: model,
            arguments: Some(json!({ "command": "rm -rf build" })),
            ..Default::default()
        }]
    }

    /// 票点 1：待审批从快照归账 —— session / task / call / 工具名 / 实参 /
    /// signal 名+版本+key / deadline 一个不少。
    #[test]
    fn 快照里的工具门归成一条待批() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1_700_086_400_000))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, Some(json!({ "command": "rm -rf build" })));
        assert!(center.apply_snapshot(Some(1), &snap, &tools));
        assert_eq!(center.items().len(), 1);
        let item = &center.items()[0];
        assert_eq!(item.phase, GatePhase::Pending);
        assert_eq!(item.request.session_id, Some(1));
        assert_eq!(item.request.task_id, 73);
        assert_eq!(item.request.call_id.as_deref(), Some("call-approve"));
        assert_eq!(item.request.tool_name.as_deref(), Some("bash"));
        assert_eq!(
            item.request.final_arguments.as_ref().unwrap()["command"],
            json!("rm -rf build")
        );
        assert_eq!(item.request.signal, "app.approval");
        assert_eq!(item.request.version, 1);
        assert_eq!(item.request.key, "approve");
        assert_eq!(item.request.deadline, Some(1_700_086_400_000));
        assert!(item.request.tool_gate);
        assert_eq!(item.request.domain, Some(ValueDomain::Approval));
        assert_eq!(center.pending_count(), 1);
    }

    /// 值已到、任务还没消费：**不是待批**（不许再画一次待批 —— 票点 4 的 duplicate）。
    #[test]
    fn 值已到但没消费的是已到待唤醒不是待批() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", true, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        assert_eq!(center.items()[0].phase, GatePhase::Arrived);
        assert_eq!(center.pending_count(), 0);
        assert!(!center.items()[0].phase.answerable());
        // 已经到的那条不许再提交（幂等窗在引擎那边，桌面这半边先拦住）。
        let identity = center.items()[0].identity();
        assert_eq!(
            center.submit(&identity, json!({ "allow": true })),
            Err(SubmitError::NotOpen(GatePhase::Arrived))
        );
    }

    /// 票点 9：没有值域 = 只读诊断，**不伪造按钮**。
    #[test]
    fn 没有值域就只读_不伪造按钮() {
        let mut center = ApprovalCenter::new();
        // 引擎没声明 approvals（部署引擎现在就是 false），等待键也没 schema。
        center.set_policy(SignalPolicy {
            signals: true,
            approvals: false,
            signals_reason: None,
            approvals_reason: Some("服务端未声明这个功能".to_string()),
        });
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", None)],
            vec![waiting("app.approval", "approve", false, None)],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let item = &center.items()[0];
        assert_eq!(item.phase, GatePhase::ReadOnly);
        assert_eq!(item.detail.as_deref(), Some("服务端未声明这个功能"));
        assert_eq!(
            center.submit(&item.identity(), json!({ "allow": true })),
            Err(SubmitError::NoDomain)
        );
    }

    /// signal 投递本身没声明（老引擎）：连只读理由都走 signals 那条。
    #[test]
    fn signal_没声明时理由取_signals_那一句() {
        let mut center = ApprovalCenter::new();
        center.set_policy(SignalPolicy {
            signals: false,
            approvals: false,
            signals_reason: Some("服务端没有声明这个端点（旧版本不支持）".to_string()),
            approvals_reason: None,
        });
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", None)],
            vec![waiting("app.approval", "approve", false, None)],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        assert_eq!(center.items()[0].phase, GatePhase::ReadOnly);
        assert!(
            center.items()[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("旧版本不支持")
        );
    }

    /// 一次批准：先 `Submitting`（防连点），计划里的 body 就是 `/v1` 那条的形状。
    #[test]
    fn 批准产出一份投递计划且不重复发() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let identity = center.items()[0].identity();
        let plan = center
            .submit(&identity, json!({ "allow": true }))
            .expect("待批可以答");
        assert_eq!(plan.task_id, 73);
        assert_eq!(plan.signal, "app.approval");
        assert_eq!(plan.version, 1);
        assert_eq!(plan.key, "approve");
        assert_eq!(plan.session_id, Some(1));
        assert_eq!(
            plan.body(),
            json!({ "signal": "app.approval", "version": 1, "key": "approve", "value": { "allow": true } })
        );
        // 提交中：连点不许再发一条（结果只等引擎回执）。
        assert_eq!(center.phase_of(&identity), Some(GatePhase::Submitting));
        assert_eq!(
            center.submit(&identity, json!({ "allow": true })),
            Err(SubmitError::NotOpen(GatePhase::Submitting))
        );
    }

    /// 五种回执各落各的相位，文案不压成「成功 / 失败」。
    #[test]
    fn 五种回执各落各的相位() {
        let cases = [
            (ReceiptOutcome::Delivered, GatePhase::Delivered),
            (ReceiptOutcome::Duplicate, GatePhase::Duplicate),
            (
                ReceiptOutcome::Invalid("不合 schema".into()),
                GatePhase::Invalid,
            ),
            (ReceiptOutcome::Closed("任务已收场".into()), GatePhase::Closed),
            (
                ReceiptOutcome::NotFound("没这条任务".into()),
                GatePhase::NotFound,
            ),
            (
                ReceiptOutcome::Undelivered("网络".into()),
                GatePhase::Undelivered,
            ),
        ];
        for (outcome, expected) in cases {
            let mut center = ApprovalCenter::new();
            center.set_policy(approved_policy());
            let snap = snapshot(
                vec![parked_task(73, "app.approval", "approve", Some(1))],
                vec![waiting("app.approval", "approve", false, Some(1))],
            );
            let tools = tool_for(73, None);
            center.apply_snapshot(Some(1), &snap, &tools);
            let identity = center.items()[0].identity();
            let plan = center.submit(&identity, json!({ "allow": true })).unwrap();
            assert!(center.on_receipt(&plan.request_id, outcome.clone()));
            assert_eq!(center.phase_of(&identity), Some(expected), "{outcome:?}");
            // 只有「没送达 / 值不合」还能再答（改正 / 重试）；其余不可答。
            let again = center.submit(&identity, json!({ "allow": true }));
            match expected {
                GatePhase::Invalid | GatePhase::Undelivered => {
                    assert!(again.is_ok(), "{expected:?} 应该允许改正 / 重试");
                }
                other => assert!(
                    matches!(again, Err(SubmitError::NotOpen(_))),
                    "{other:?} 不该再答：{again:?}"
                ),
            }
        }
    }

    /// 交付结果是 durable 接收 —— **不是工具已经做完**（票点 4）。
    #[test]
    fn 已送达不等于工具已完成() {
        assert!(GatePhase::Delivered.detail().contains("不等同于"));
        assert_ne!(GatePhase::Delivered.detail(), GatePhase::Consumed.detail());
    }

    /// 票面判据「断网时不把回答当已送达」+「恢复后用幂等锚重试，不产生第二个决定」。
    #[test]
    fn 断网是没送达_重试用同一个锚() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let identity = center.items()[0].identity();
        let first = center.submit(&identity, json!({ "allow": true })).unwrap();
        center.on_receipt(
            &first.request_id,
            ReceiptOutcome::Undelivered("网络：连接被重置".into()),
        );
        assert_eq!(center.phase_of(&identity), Some(GatePhase::Undelivered));
        let retry = center.submit(&identity, json!({ "allow": true })).unwrap();
        // 幂等锚：同任务 / 同 signal / 同 key / 同版本，值一字不改。
        assert_eq!(retry.task_id, first.task_id);
        assert_eq!(retry.signal, first.signal);
        assert_eq!(retry.key, first.key);
        assert_eq!(retry.version, first.version);
        assert_eq!(retry.value, first.value);
        assert_eq!(retry.request_id, first.request_id, "重试用同一个关联 id");
        // 第一次其实落库了 → 引擎回 duplicate：值到了，不是失败。
        assert!(center.on_receipt(&retry.request_id, ReceiptOutcome::Duplicate));
        assert_eq!(center.phase_of(&identity), Some(GatePhase::Duplicate));
    }

    /// 票点 6：参数变了 = 另一条 gate，旧答案不能复用（同一个审批中心，新快照）。
    #[test]
    fn 参数变了旧答案不生效() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let before = tool_for(73, Some(json!({ "command": "rm -rf build" })));
        center.apply_snapshot(Some(1), &snap, &before);
        let old_identity = center.items()[0].identity();
        let plan = center.submit(&old_identity, json!({ "allow": true })).unwrap();
        center.on_receipt(&plan.request_id, ReceiptOutcome::Delivered);
        // 参数被 `beforeTool` 改写后重新审：同一个 key，新参数。
        let mut changed = before.clone();
        changed[0].arguments = Some(json!({ "command": "rm -rf /" }));
        center.apply_snapshot(Some(1), &snap, &changed);
        let new_identity = center.items()[0].identity();
        assert_ne!(old_identity, new_identity, "指纹跟着参数变");
        assert_eq!(
            center.items()[0].phase,
            GatePhase::Pending,
            "新的那条要重新批"
        );
        // 旧的答案还在账上（已送达），但它对新的参数**不生效**。
        assert_eq!(center.phase_of(&old_identity), Some(GatePhase::Delivered));
        assert_eq!(center.pending_count(), 1);
        assert!(center.items()[0].request.arguments_replaced());
    }

    /// 快照把等待键撤了：本窗口答过的 = 已结算，别处的 = 不再等待。
    #[test]
    fn 快照撤掉等待键_本窗口答过的算结算() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let identity = center.items()[0].identity();
        let plan = center.submit(&identity, json!({ "allow": true })).unwrap();
        center.on_receipt(&plan.request_id, ReceiptOutcome::Delivered);
        // 引擎把任务唤醒了：任务与等待键都不在快照里了。
        center.apply_snapshot(Some(1), &snapshot(Vec::new(), Vec::new()), &[]);
        assert!(center.items().is_empty());
        assert_eq!(center.phase_of(&identity), Some(GatePhase::Consumed));
        assert_eq!(center.pending_count(), 0);
    }

    /// 没答过就没了（别处作答 / 任务收场 / 过期）：照实说「不再等待」。
    #[test]
    fn 没答过就消失了的是不再等待() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let identity = center.items()[0].identity();
        center.apply_snapshot(Some(1), &snapshot(Vec::new(), Vec::new()), &[]);
        assert_eq!(center.phase_of(&identity), Some(GatePhase::Gone));
    }

    /// 票面判据「两个窗口同时点」：别的窗口先到 → 我们这条拿到真实的 duplicate。
    #[test]
    fn 两个窗口同时点只认引擎回执() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let identity = center.items()[0].identity();
        let mine = center.submit(&identity, json!({ "allow": true })).unwrap();
        // 另一个窗口先投了：快照里这条变成「值已到」；我们的回执是 duplicate。
        let arrived = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", true, Some(1))],
        );
        center.apply_snapshot(Some(1), &arrived, &tools);
        center.on_receipt(&mine.request_id, ReceiptOutcome::Duplicate);
        assert_eq!(center.phase_of(&identity), Some(GatePhase::Duplicate));
        assert_eq!(center.items().len(), 1, "不许画成两条待批");
        assert_eq!(center.pending_count(), 0);
    }

    /// 票点 7：deadline 只用引擎值格式化 / 倒计时，本地墙钟过了不改状态。
    #[test]
    fn deadline_只格式化不改任务状态() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let deadline = 1_700_086_400_000;
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(deadline))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let request = &center.items()[0].request;
        assert_eq!(request.remaining_ms(deadline - 90_000), Some(90_000));
        assert_eq!(
            request.deadline_text(deadline - 90_000).as_deref(),
            Some("还剩 1 分")
        );
        assert_eq!(request.remaining_ms(deadline), None);
        assert_eq!(
            request.deadline_text(deadline + 5).as_deref(),
            Some("已到截止（以引擎回执为准）")
        );
        // 墙钟过了不替引擎下结论：相位仍是待批，状态一个字节没动。
        assert_eq!(center.items()[0].phase, GatePhase::Pending);
    }

    /// 票点 8：扩展熔断 → fail-closed，只读解释，**没有「仍然执行」**。
    #[test]
    fn 熔断的_gate_只读拒绝不放行() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let mut tools = tool_for(73, None);
        tools[0].diagnostics = vec![
            nous_engine::sse::ToolDiagnostic {
                severity: "error".into(),
                message: "审批扩展不可用（扩展 approval 已熔断）；为避免在审批缺席时放行，本次工具调用被拒绝".into(),
                code: Some("blocked".into()),
                extra: Default::default(),
            },
            // 同一条工具上另有 info 诊断：不归拒绝。
            nous_engine::sse::ToolDiagnostic {
                severity: "info".into(),
                message: "慢调用".into(),
                code: None,
                extra: Default::default(),
            },
        ];
        center.apply_snapshot(Some(1), &snapshot(Vec::new(), Vec::new()), &tools);
        assert!(center.items().is_empty());
        assert_eq!(center.refusals().len(), 1);
        let refusal = &center.refusals()[0];
        assert_eq!(refusal.task_id, Some(73));
        assert_eq!(refusal.call_id, "call-approve");
        assert!(refusal.message.starts_with(APPROVAL_UNAVAILABLE));
        // 拒绝没有可答的 gate：任何 submit 都找不到对象（没有 override 入口）。
        assert_eq!(
            center.submit(&GateKey::default(), json!({ "allow": true })),
            Err(SubmitError::UnknownGate)
        );
        // 机器码那条也认。
        tools[0].diagnostics = vec![nous_engine::sse::ToolDiagnostic {
            severity: "error".into(),
            message: "gate unavailable".into(),
            code: Some(GATE_UNAVAILABLE_CODE.into()),
            extra: Default::default(),
        }];
        center.apply_snapshot(Some(1), &snapshot(Vec::new(), Vec::new()), &tools);
        assert_eq!(center.refusals().len(), 1);
        assert_eq!(center.refusals()[0].code.as_deref(), Some(GATE_UNAVAILABLE_CODE));
    }

    /// 票点 10：重复事件不重复轰炸（同一份快照重放只弹一次）。
    #[test]
    fn 通知按身份去重() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        let first = center.take_announcements();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, AnnounceKind::Appeared);
        // 同一份快照再来一次（重连 / 重放）：不再弹。
        center.apply_snapshot(Some(1), &snap, &tools);
        assert!(center.take_announcements().is_empty());
        // 结算一次：弹一条 Settled，之后不再弹。
        center.apply_snapshot(Some(1), &snapshot(Vec::new(), Vec::new()), &[]);
        let settled = center.take_announcements();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].kind, AnnounceKind::Settled);
        center.apply_snapshot(Some(1), &snapshot(Vec::new(), Vec::new()), &[]);
        assert!(center.take_announcements().is_empty());
    }

    /// 票点 2 的跨会话那半：`busy` 是引擎算好的任务状态，照它说「在等外部输入」。
    #[test]
    fn 其它会话的待办指示只认_busy() {
        let session = |id: i64, busy: Value| -> Session {
            serde_json::from_value(json!({
                "id": id,
                "name": "",
                "thinkingLevels": [],
                "skills": [],
                "readOnly": false,
                "busy": busy
            }))
            .unwrap()
        };
        let blank: Session = serde_json::from_value(json!({
            "id": 99,
            "name": "",
            "thinkingLevels": [],
            "skills": [],
            "readOnly": false
        }))
        .unwrap();
        let sessions = vec![
            session(1, json!("running")),
            session(2, json!("sleeping")),
            session(3, json!("waiting")),
            session(4, json!("queued")),
            blank,
        ];
        assert_eq!(other_sessions_waiting(&sessions, Some(1)), vec![2, 3]);
        assert_eq!(other_sessions_waiting(&sessions, Some(2)), vec![3]);
    }

    /// 排序：deadline 近的在前，没有 deadline 的殿后。
    #[test]
    fn 待办按_deadline_排序() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![
                parked_task(75, "app.approval", "c", None),
                parked_task(74, "app.approval", "b", Some(200)),
                parked_task(73, "app.approval", "a", Some(100)),
            ],
            vec![
                waiting("app.approval", "a", false, None),
                waiting("app.approval", "b", false, None),
                waiting("app.approval", "c", false, None),
            ],
        );
        center.apply_snapshot(Some(1), &snap, &[]);
        let order: Vec<i64> = center.items().iter().map(|i| i.request.task_id).collect();
        assert_eq!(order, vec![73, 74, 75]);
    }

    /// 票点 9 的另一半：等待键自带 schema 就按它出表单，认不出来的不画。
    #[test]
    fn schema_出表单_认不出来的只读() {
        let mut entry = waiting("ci.done", "ci-1", false, Some(2));
        entry.extra.insert(
            "schema".into(),
            json!({
                "type": "object",
                "required": ["ok"],
                "properties": {
                    "ok": { "type": "boolean" },
                    "mode": { "type": "string", "enum": ["fast", "full"] },
                    "note": { "type": "string" },
                    "retries": { "type": "integer" }
                }
            }),
        );
        let mut center = ApprovalCenter::new();
        // 引擎没声明 approvals：schema 是另一条合法值域。
        center.set_policy(SignalPolicy {
            signals: true,
            approvals: false,
            signals_reason: None,
            approvals_reason: Some("服务端未声明这个功能".into()),
        });
        let task = Task {
            id: 80,
            kind: Some("pi.generation".into()),
            state: Some(TaskState {
                status: Some("sleeping".into()),
                signals: vec![WaitingSignal {
                    signal: "ci.done".into(),
                    key: "ci-1".into(),
                    extra: Default::default(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let snap = snapshot(vec![task], vec![entry.clone()]);
        center.apply_snapshot(Some(1), &snap, &[]);
        let item = &center.items()[0];
        assert_eq!(item.phase, GatePhase::Pending);
        let Some(ValueDomain::Form(plan)) = &item.request.domain else {
            panic!("schema 认出来了就该是表单：{:?}", item.request.domain);
        };
        assert_eq!(plan.fields.len(), 4);
        let identity = item.identity();
        // 必填缺了 → 本地先拦（引擎也会拦，但别白跑一趟）。
        assert!(matches!(
            center.submit(&identity, json!({ "mode": "fast" })),
            Err(SubmitError::BadValue(_))
        ));
        // 类型不对 → 拦。
        assert!(matches!(
            center.submit(&identity, json!({ "ok": "yes" })),
            Err(SubmitError::BadValue(_))
        ));
        // 枚举外 → 拦。
        assert!(matches!(
            center.submit(&identity, json!({ "ok": true, "mode": "slow" })),
            Err(SubmitError::BadValue(_))
        ));
        let plan = center
            .submit(&identity, json!({ "ok": true, "mode": "fast", "retries": 2 }))
            .expect("合规的值可以投");
        assert_eq!(plan.version, 2, "版本取等待键声明的那个");
        assert!(plan.schema.is_some(), "schema 原样带上，引擎按它校验");
        // 认不出来的 schema（嵌套对象）→ 只读，不画表单。
        let mut nested = waiting("ci.done", "ci-1", false, Some(2));
        nested.extra.insert(
            "schema".into(),
            json!({
                "type": "object",
                "properties": { "deep": { "type": "object" } }
            }),
        );
        let mut again = ApprovalCenter::new();
        again.set_policy(approved_policy());
        again.apply_snapshot(Some(1), &snapshot(vec![], vec![nested]), &[]);
        assert!(again.items().is_empty(), "没任务就没有 gate（等待键不单独成卡）");
    }

    /// 服务端故障 / 401 都不是成功；`404` 尤其不许当成功（`坑.md` 98）。
    #[test]
    fn 回执映射_404_不当成功() {
        let engine = |status: u16, result: Option<&str>| {
            ReceiptOutcome::from_result(Err(SignalError::Engine {
                status,
                message: "x".into(),
                result: result.map(str::to_string),
            }))
        };
        assert_eq!(engine(404, Some("not_found")), ReceiptOutcome::NotFound("引擎 404：x".into()));
        assert_eq!(engine(409, Some("closed")), ReceiptOutcome::Closed("引擎 409：x".into()));
        assert_eq!(engine(400, Some("invalid")), ReceiptOutcome::Invalid("引擎 400：x".into()));
        assert!(matches!(engine(503, None), ReceiptOutcome::Undelivered(_)));
        assert!(matches!(engine(401, None), ReceiptOutcome::Undelivered(_)));
        // 2xx 但 `result` 不认识：不猜成成功。
        let odd: SignalReceipt = serde_json::from_str(r#"{"result":"expired"}"#).unwrap();
        assert!(matches!(
            ReceiptOutcome::from_result(Ok(odd)),
            ReceiptOutcome::Undelivered(_)
        ));
        let good: SignalReceipt = serde_json::from_str(r#"{"result":"delivered"}"#).unwrap();
        assert_eq!(ReceiptOutcome::from_result(Ok(good)), ReceiptOutcome::Delivered);
    }

    /// 能力表 → 策略（判定只在 `capability::agent_gate`）：部署引擎 `approvals=false`。
    #[test]
    fn 能力表翻成策略() {
        let caps = caps_with_agent(true, false);
        let policy = SignalPolicy::from_caps(Some(&caps));
        assert!(policy.signals);
        assert!(!policy.approvals);
        assert!(policy.can_deliver());
        assert!(policy.approvals_reason.is_some());
        // 没有能力表 = 全灰（fail-closed），不当作能用。
        let blank = SignalPolicy::from_caps(None);
        assert!(!blank.signals && !blank.can_deliver());
        assert!(blank.signals_reason.is_some());
    }

    /// 一份最小 `capabilities`（与 `capability.rs` 单测里那份同形）。
    fn caps_with_agent(signals: bool, approvals: bool) -> Capabilities {
        serde_json::from_value(json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.50" },
            "modules": [{ "name": "Sessions", "enabled": true, "endpoints": [] }],
            "runtime": { "provider": { "configured": true, "kind": "real" } },
            "agent": {
                "contract": 2,
                "snapshot": { "cut": "seq", "fields": ["session", "live", "tasks"] },
                "events": {
                    "identity": ["sessionId", "seq", "taskId", "callId"],
                    "runIdentity": "live.run.taskId",
                    "seq": { "last": "seq", "first": "seqFrom", "gapsAreLossless": true },
                    "slowConsumer": "disconnect"
                },
                "features": { "signals": signals, "approvals": approvals },
                "whenBusy": {
                    "accepted": ["queue", "interrupt", "followUp"],
                    "aliases": { "followUp": "queue" },
                    "unsupported": ["steer", "reject"]
                }
            }
        }))
        .unwrap()
    }

    /// 能力表晚到（开机先拿快照、后拿 caps）：在场 gate 当场翻成可答，不丢一条待批。
    #[test]
    fn 能力表晚到不丢待批() {
        let mut center = ApprovalCenter::new();
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        // 第一帧：能力还没探到（默认全灰）。
        center.apply_snapshot(Some(1), &snap, &tools);
        assert_eq!(center.items()[0].phase, GatePhase::ReadOnly);
        // caps 到了：同一条 gate 当场变待批（不用等下一帧快照）。
        assert!(center.set_policy(approved_policy()));
        assert_eq!(center.items()[0].phase, GatePhase::Pending);
        assert!(center.items()[0].request.domain.is_some());
        // 反过来（caps 重探说不行了）：待批变只读。
        assert!(center.set_policy(SignalPolicy::default()));
        assert_eq!(center.items()[0].phase, GatePhase::ReadOnly);
    }

    /// 真引擎的首帧夹具（`nous-app` 的 faux `approval` 场景现抓）必须归出一条 gate：
    /// 这是「Desk 不需要读 Rust 内部类型就能实现」的正面证据 —— 形状变了这条先红。
    #[test]
    fn 真引擎审批场景首帧归出_gate() {
        let raw = include_str!("../../nous-engine/tests/fixtures/agent/approval.json");
        let frame: nous_engine::Frame = serde_json::from_str(raw).expect("夹具可解析");
        let mut center = ApprovalCenter::new();
        // 部署引擎 `agent.features.approvals = false`（真值，`capabilities-agent.json`）：
        // 这条 gate 只能只读 —— 但「值已到」这件事仍要说出来。
        center.set_policy(SignalPolicy {
            signals: true,
            approvals: false,
            signals_reason: None,
            approvals_reason: Some("服务端未声明这个功能".to_string()),
        });
        let nous_engine::SseEvent::Snapshot(snapshot) = &frame.event else {
            panic!("审批场景的首帧不是 snapshot");
        };
        let state = SnapshotState {
            envelope: Default::default(),
            entries: snapshot.entries.clone(),
            generation: snapshot.generation.clone(),
            live: snapshot.live.clone().unwrap_or_default(),
            tasks: snapshot.tasks.clone(),
            submissions: snapshot.submissions.clone(),
            documents: snapshot.documents.clone(),
            signals: snapshot.signals.clone(),
            context: snapshot.context.clone(),
        };
        // 夹具里的槽没有实参（模型发起的调用，参数在 assistant entry 里），
        // 所以这里只给一张空槽 —— 工具名与 callId 照样要能对上。
        let tools = vec![ToolRun {
            id: "call-approve".to_string(),
            name: "bash".to_string(),
            status: "sleeping".to_string(),
            task_id: Some(73),
            ..Default::default()
        }];
        center.apply_snapshot(Some(1), &state, &tools);
        assert_eq!(center.items().len(), 1, "一条 gate（那个 key）");
        let item = &center.items()[0];
        assert_eq!(item.request.task_id, 73);
        assert_eq!(item.request.call_id.as_deref(), Some("call-approve"));
        assert_eq!(item.request.tool_name.as_deref(), Some("bash"));
        assert_eq!(item.request.signal, "app.approval");
        assert_eq!(item.request.key, "approve");
        assert_eq!(item.request.version, 1);
        assert_eq!(item.request.deadline, Some(1_700_086_400_000));
        assert!(item.request.tool_gate, "`pi.tool` + checkpoint call = 工具门");
        // 夹具里同一个 key 还有一条 `arrived:true`（值已到、没消费）—— 不许再画成待批。
        assert!(item.request.arrived);
        assert_eq!(item.phase, GatePhase::Arrived);
        assert_eq!(center.pending_count(), 0);
        assert!(center.refusals().is_empty());
    }

    /// 七态各说各的话：相位标签两两不同，文案不把五种结果压成「成功 / 失败」。
    #[test]
    fn 相位标签与文案两两不同() {
        let phases = [
            GatePhase::Pending,
            GatePhase::ReadOnly,
            GatePhase::Arrived,
            GatePhase::Submitting,
            GatePhase::Delivered,
            GatePhase::Duplicate,
            GatePhase::Invalid,
            GatePhase::Closed,
            GatePhase::NotFound,
            GatePhase::Undelivered,
            GatePhase::Consumed,
            GatePhase::Gone,
        ];
        let labels: BTreeSet<&str> = phases.iter().map(|phase| phase.label()).collect();
        let details: BTreeSet<&str> = phases.iter().map(|phase| phase.detail()).collect();
        assert_eq!(labels.len(), phases.len(), "标签不许撞车：{labels:?}");
        assert_eq!(details.len(), phases.len(), "文案不许撞车：{details:?}");
        // 只剩三个相位能按键回答（点击与键盘 Action 同一个判定）。
        let answerable: Vec<GatePhase> =
            phases.iter().copied().filter(|phase| phase.answerable()).collect();
        assert_eq!(
            answerable,
            vec![GatePhase::Pending, GatePhase::Invalid, GatePhase::Undelivered]
        );
    }

    /// 票面判据「危险工具 park → Desk 重开 → 问题仍在」：审批中心是**从快照重建**的，
    /// 进程重启不丢待办（真相在引擎盘上，不在本机布尔）。
    #[test]
    fn desk_重开同一条快照仍是同一条待批() {
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        let mut before_restart = ApprovalCenter::new();
        before_restart.set_policy(approved_policy());
        before_restart.apply_snapshot(Some(1), &snap, &tools);
        let identity = before_restart.items()[0].identity();
        // 重启：新中心（本地投递记录全丢），同一份快照。
        let mut after_restart = ApprovalCenter::new();
        after_restart.set_policy(approved_policy());
        after_restart.apply_snapshot(Some(1), &snap, &tools);
        assert_eq!(after_restart.items()[0].identity(), identity);
        assert_eq!(after_restart.items()[0].phase, GatePhase::Pending);
    }

    /// 票面判据「不把允许缓存成下一次自动许可」：新任务 + **完全相同的参数/键**
    /// 仍然要重新批 —— 只有用户动作能产生投递，没有「上次批过就自动放行」这条路径。
    #[test]
    fn 批过一次不自动许可下一次() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let first = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &first, &tools);
        let identity = center.items()[0].identity();
        let plan = center.submit(&identity, json!({ "allow": true })).unwrap();
        center.on_receipt(&plan.request_id, ReceiptOutcome::Delivered);
        // 下一轮又来了同样的调用（新任务 74、同 signal/key/参数）。
        let second = snapshot(
            vec![parked_task(74, "app.approval", "approve", Some(2))],
            vec![waiting("app.approval", "approve", false, Some(2))],
        );
        let next_tools = vec![ToolRun {
            task_id: Some(74),
            ..tools[0].clone()
        }];
        center.apply_snapshot(Some(1), &second, &next_tools);
        let next = &center.items()[0];
        assert_eq!(next.request.task_id, 74);
        assert_eq!(next.phase, GatePhase::Pending, "新的一次调用要重新批");
        assert!(
            center.answers.values().all(|record| record.phase != GatePhase::Submitting),
            "没有自动投递"
        );
    }

    /// 切会话：旧会话的 gate 不带到新会话（一份 `Live` 一条会话）。
    #[test]
    fn 切会话不串账() {
        let mut center = ApprovalCenter::new();
        center.set_policy(approved_policy());
        let snap = snapshot(
            vec![parked_task(73, "app.approval", "approve", Some(1))],
            vec![waiting("app.approval", "approve", false, Some(1))],
        );
        let tools = tool_for(73, None);
        center.apply_snapshot(Some(1), &snap, &tools);
        assert_eq!(center.items()[0].request.session_id, Some(1));
        center.apply_snapshot(Some(2), &snapshot(Vec::new(), Vec::new()), &[]);
        assert!(center.items().is_empty());
    }
}
