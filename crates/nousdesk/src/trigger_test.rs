//! 触发器「试跑」宽层 —— **纯逻辑那一半**（Desk#40，引擎半边 Nous#108）。
//!
//! 为什么不写在 `triggers.rs` 里：那边 `State` 带一堆 GPUI `Entity`，`#[test]` 一展开
//! 就撞递归上限（`坑.md` 68）。这里只认 `TriggerParam` / `TriggerTestOut` 和几个字符串，
//! 不认 `Context` / `Entity` —— 参数行的预填、取值拼成请求体、事件 JSON 的本地校验、
//! 回包的显示行全在这里能被 `#[test]` 直接钉住；`triggers.rs` 只负责把结果画出来。
//!
//! 三条不许越线：
//! 1. **成败是引擎的**（`ok` / `exitCode`），客户端不拿 `exitCode == 0` 再算一遍；
//! 2. **`ok:false` 是结果不是协议错**：`stderr` 原文照贴，只在显示层截断且要说出来截过；
//! 3. **客户端只校验「事件是不是 JSON」**（不然请求发不出去），参数取值一律原样交引擎 ——
//!    必填 / 类型 / 枚举的判定在引擎（试跑就是去问它「这样传对不对」）。

use nous_engine::triggers::{TriggerParam, TriggerTestOut};

/// 头部副标题：写死，跟发布那条 HEAD 语义对齐（跑的是工作区那一版，不是 HEAD）。
pub(crate) const SUBTITLE: &str = "工作区版（不是 HEAD）";

/// 常驻 hint：这一层不写任何东西 —— 跟「保存 ≠ 发布」同一套话术。
pub(crate) const HINT: &str = "不落盘 · 不提交 · 不触发真事件";

/// 右栏空态：还没跑（票面钉死的一句）。
pub(crate) const EMPTY: &str = "还没跑 · 左边填好点运行";

/// 跑中那一行：**不装进度帧**（引擎一次跑完才回话，跟 publish / rollback 同规矩），
/// 只转圈 + 已用 Ns。
pub(crate) const RUNNING: &str = "试跑中 · 引擎一次跑完才回话";

/// 事件框初值：空态给一段模板比空白好（照着改一下就能跑）。
pub(crate) const EVENT_TEMPLATE: &str = "{\n  \"type\": \"git.push\",\n  \"repo\": \"nous\",\n  \"commits\": 2,\n  \"pusher\": \"joe\"\n}";

/// 一个参数的取值行（左栏「参数」那几行）。
///
/// `value` 是**已经归一成文本**的那一格：文本 / 数字 / 布尔走输入框，`select` 走下拉，
/// 两者都落在同一个 `String` 上 —— 拼请求体时只认这一格。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub name: String,
    pub kind: String,
    pub required: bool,
    pub options: Vec<String>,
    pub value: String,
    /// 行尾那一行小字：`必填` / `默认 10` / 空（空就不画）。
    pub note: String,
}

impl Row {
    /// 从清单里的参数声明造一行：`default` 预填进 `value`，`select` 没默认就选第一个选项。
    pub(crate) fn of(p: &TriggerParam) -> Self {
        let default_text = p.default.as_ref().and_then(scalar_text);
        let value = match (&default_text, p.kind.as_str()) {
            (Some(d), _) => d.clone(),
            // 下拉不许空着：选项表的第一项就是默认（不然第一眼是个空框，还得多点一次）。
            (None, "select") => p.options.first().cloned().unwrap_or_default(),
            (None, _) => String::new(),
        };
        let note = if p.required {
            "必填".to_string()
        } else if let Some(d) = &default_text {
            format!("默认 {d}")
        } else {
            String::new()
        };
        Self {
            name: p.name.clone(),
            kind: p.kind.clone(),
            required: p.required,
            options: p.options.clone(),
            value,
            note,
        }
    }
}

/// 清单参数 → 一轮取值行（顺序照清单，不重排：人对着参数文档填）。
pub(crate) fn rows(params: &[TriggerParam]) -> Vec<Row> {
    params.iter().map(Row::of).collect()
}

/// JSON 标量 → 文本（对象 / 数组也给一行紧凑 JSON；`null` 当作没有）。
fn scalar_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// 清单参数声明与现在这几行是不是**同一份**（名字 + 类型，按顺序）。
///
/// 同一个触发器再打开试跑层时用：同一份就不重铺 —— 改过的取值、建好的输入框都留着
/// （关一次层不该丢一次草稿）；声明变了就必须重铺，否则输入框和参数对不上号。
pub(crate) fn same_shape(rows: &[Row], params: &[TriggerParam]) -> bool {
    rows.len() == params.len()
        && rows
            .iter()
            .zip(params)
            .all(|(row, p)| row.name == p.name && row.kind == p.kind)
}

/// 取值行 → 请求体的 `params` 对象。
///
/// **类型按清单声明的 `type` 转**（`number` / `epoch` 给数字、`boolean` 给布尔、其余给串）；
/// 转不动就原样给串 —— 判定在引擎，客户端不替它判「这算不算合法 epoch」。
/// 空值且非必填：**不出现这个键**（让引擎用它自己的默认，别塞一个 `""` 进去）。
pub(crate) fn params_json(rows: &[Row]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for row in rows {
        let text = row.value.trim();
        if text.is_empty() {
            if row.required {
                // 必填写空：把空串交给引擎，让它自己说「缺 repo」——比客户端自己编一句话强。
                map.insert(row.name.clone(), serde_json::Value::String(String::new()));
            }
            continue;
        }
        let value = match row.kind.as_str() {
            "number" | "epoch" => text
                .parse::<i64>()
                .map(serde_json::Value::from)
                .unwrap_or_else(|_| serde_json::Value::String(text.to_string())),
            "boolean" => match text {
                "true" => serde_json::Value::Bool(true),
                "false" => serde_json::Value::Bool(false),
                _ => serde_json::Value::String(text.to_string()),
            },
            _ => serde_json::Value::String(text.to_string()),
        };
        map.insert(row.name.clone(), value);
    }
    serde_json::Value::Object(map)
}

/// 事件框的**本地**校验：只问「这是不是一个 JSON 对象」。
///
/// 为什么这一层必须有：不合法的 JSON 根本发不出去（body 里 `event` 是个对象字段）。
/// 但**不许**顺手判业务（`type` 合不合法、`repo` 该不该有）—— 那是引擎的事。
pub(crate) fn parse_event(text: &str) -> Result<serde_json::Value, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("事件是空的：给一段 JSON（`{ \"type\": \"git.push\" }` 就够）".to_string());
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(v @ serde_json::Value::Object(_)) => Ok(v),
        Ok(_) => Err("事件得是一个 JSON 对象，不是一个裸值".to_string()),
        Err(e) => Err(format!("事件不是合法 JSON：{e}")),
    }
}

/// `exit 0 · 812ms`（失败就是 `exit 2 · 340ms`，码是引擎原文）。
pub(crate) fn exit_line(out: &TriggerTestOut) -> String {
    format!("exit {} · {}ms", out.exit_code, out.elapsed_ms)
}

/// 跑中那一行右边的「已用 Ns」：本地计时（引擎不给进度，回来之前只有这个能走）。
pub(crate) fn used_text(secs: u64) -> String {
    format!("已用 {secs}s")
}

/// 结果那条横线：`✓ 试跑通过 · 会照这样跑一次` / `✗ 试跑失败 · 引擎原文在上面`。
pub(crate) fn verdict_line(out: &TriggerTestOut) -> (&'static str, bool) {
    if out.ok {
        ("✓ 试跑通过", true)
    } else {
        ("✗ 试跑失败 · 引擎原文在上面", false)
    }
}

/// `result` 那一格的文本（有才画；紧凑 JSON 不好读，所以按 2 空格缩进排版）。
pub(crate) fn result_text(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(name: &str, kind: &str, required: bool, default: Option<serde_json::Value>) -> TriggerParam {
        TriggerParam {
            name: name.to_string(),
            kind: kind.to_string(),
            label: None,
            required,
            help: None,
            default,
            options: vec![],
            extra: Default::default(),
        }
    }

    fn out(ok: bool, code: i64, ms: u64) -> TriggerTestOut {
        TriggerTestOut {
            ok,
            exit_code: code,
            stdout: String::new(),
            stderr: String::new(),
            result: None,
            elapsed_ms: ms,
            extra: Default::default(),
        }
    }

    #[test]
    fn rows_prefill_defaults_and_mark_required() {
        let params = vec![
            param("repo", "string", true, None),
            param("max_events", "number", false, Some(serde_json::json!(10))),
            {
                let mut p = param("mode", "select", false, None);
                p.options = vec!["single-shot".into(), "持续".into()];
                p
            },
        ];
        let rows = rows(&params);
        assert_eq!(rows.len(), 3);
        // 顺序照清单，不重排。
        assert_eq!(rows[0].name, "repo");
        assert_eq!(rows[0].note, "必填");
        assert_eq!(rows[1].value, "10", "default 要预填进取值格");
        assert_eq!(rows[1].note, "默认 10");
        // 下拉不许空着：没默认就选第一项。
        assert_eq!(rows[2].value, "single-shot");
        assert!(rows[2].note.is_empty());
    }

    #[test]
    fn same_shape_keeps_a_draft_when_the_manifest_has_not_moved() {
        let params = vec![
            param("repo", "string", true, None),
            param("max_events", "number", false, Some(serde_json::json!(10))),
        ];
        // 同一份清单：层再打开时不重铺，改过的取值与建好的输入框都留着。
        assert!(same_shape(&rows(&params), &params));
        // 名字 / 类型 / 顺序动了：重铺（不然输入框和参数对不上号）。
        let renamed = vec![params[0].clone(), param("count", "number", false, None)];
        assert!(!same_shape(&rows(&params), &renamed));
        let retyped = vec![params[0].clone(), param("max_events", "epoch", false, None)];
        assert!(!same_shape(&rows(&params), &retyped));
        let swapped = vec![params[1].clone(), params[0].clone()];
        assert!(!same_shape(&rows(&params), &swapped));
        // 第一次打开（还没铺过）：必须铺。
        assert!(!same_shape(&[], &params));
    }

    #[test]
    fn params_json_types_follow_the_manifest() {
        let rows = vec![
            Row { name: "repo".into(), kind: "string".into(), required: true, options: vec![], value: "nous".into(), note: String::new() },
            Row { name: "max_events".into(), kind: "number".into(), required: false, options: vec![], value: "10".into(), note: String::new() },
            Row { name: "epoch".into(), kind: "epoch".into(), required: false, options: vec![], value: "1767000000".into(), note: String::new() },
            Row { name: "dry".into(), kind: "boolean".into(), required: false, options: vec![], value: "true".into(), note: String::new() },
            // 空 + 非必填：这个键不出现（让引擎用自己的默认）。
            Row { name: "mode".into(), kind: "select".into(), required: false, options: vec![], value: "  ".into(), note: String::new() },
            // 空 + 必填：空串照发，让引擎说「缺 repo」。
            Row { name: "who".into(), kind: "string".into(), required: true, options: vec![], value: String::new(), note: String::new() },
        ];
        assert_eq!(
            params_json(&rows),
            serde_json::json!({
                "repo": "nous",
                "max_events": 10,
                "epoch": 1767000000_i64,
                "dry": true,
                "who": ""
            })
        );
    }

    #[test]
    fn params_json_never_judges_a_bad_number() {
        // 转不动就原样给串：判定在引擎，客户端不替它算「这算不算 epoch」。
        let rows = vec![Row { name: "epoch".into(), kind: "epoch".into(), required: false, options: vec![], value: "明天".into(), note: String::new() }];
        assert_eq!(params_json(&rows), serde_json::json!({ "epoch": "明天" }));
    }

    #[test]
    fn event_must_be_a_json_object() {
        assert!(parse_event("").is_err());
        assert!(parse_event("   ").is_err(), "只有空白也算空");
        // 裸值 / 数组不是对象：发过去引擎也没法当事件。
        assert!(parse_event("[1,2]").is_err());
        assert!(parse_event("\"git.push\"").is_err());
        let err = parse_event("{ \"type\": }").unwrap_err();
        assert!(err.contains("不是合法 JSON"), "要说清是什么毛病：{err}");
        let ok = parse_event("  { \"type\": \"git.push\" }  ").unwrap();
        assert_eq!(ok["type"], "git.push");
    }

    #[test]
    fn failure_is_a_result_and_keeps_engine_words() {
        let bad = out(false, 2, 340);
        assert_eq!(exit_line(&bad), "exit 2 · 340ms");
        assert_eq!(verdict_line(&bad), ("✗ 试跑失败 · 引擎原文在上面", false));
        let good = out(true, 0, 812);
        assert_eq!(exit_line(&good), "exit 0 · 812ms");
        assert_eq!(verdict_line(&good), ("✓ 试跑通过", true));
    }

    #[test]
    fn used_text_counts_seconds_not_frames() {
        // 引擎一次跑完才回话：跑中只有「已用 Ns」，没有百分比。
        assert_eq!(used_text(0), "已用 0s");
        assert_eq!(used_text(37), "已用 37s");
    }

    #[test]
    fn result_text_is_pretty_json() {
        let v = serde_json::json!({ "session": "s-1041", "entries": 1 });
        let text = result_text(&v);
        assert!(text.contains("\n"), "排一下版，别挤成一行：{text}");
        assert!(text.contains("\"session\""));
    }
}
