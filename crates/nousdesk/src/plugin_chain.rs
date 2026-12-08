//! Desk#25 · 09 能力链路：`Feature 声明 → probe 端点 → gate 结论` 的**画法**。
//!
//! 判定只有 `capability.rs` 一份：这里不写新的 if，只把 `Feature::probe_path()`
//! 与 `gate_feature()` 的结果投影成三步，断在哪步哪步给红。
//! 示例三条（demo 定稿）：设备一路绿；元素库断在③（`elements` 模块名对不上）；
//! 选择断在③（capabilities 的 16 行里没有这个模块）。

use nous_engine::Capabilities;

use crate::capability::{self, Feature, Gate};

/// 一步的状态。绿 = 过了，红 = 断在这一步。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Pass,
    Fail,
}

/// 三步链。每一步的文案由调用方按 `feature` 拼；这里只装状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chain {
    pub declared: Step,
    pub probe: Step,
    pub gate: Step,
}

impl Chain {
    /// 第一次红灯是第几步（1/2/3）；全绿给 `None`。
    pub fn broken_at(&self) -> Option<u8> {
        if self.declared == Step::Fail {
            Some(1)
        } else if self.probe == Step::Fail {
            Some(2)
        } else if self.gate == Step::Fail {
            Some(3)
        } else {
            None
        }
    }
}

/// 三步的事实都取自 `capability.rs`：
/// ① `Feature` 变体在客户端有声明（传进来的就是）；
/// ② probe 端点必须在 capabilities 的模块声明里（同一条 `endpoint_enabled` 通道）；
/// ③ gate 结论（同一条 `gate_feature()` —— agent 面走 `agent` 块，页面级走模块门）。
///
/// ③ 走分派而不是直接 `gate()`：`Feature::Signals` 这类**没有自己模块**的能力，
/// 直接 `gate()` 会永远 `Unknown`。现在这三条示例都是页面级，行为不变；
/// 但哪天把 agent 面加进这一屏，不会静默画成「断在③」。
pub fn chain(caps: &Capabilities, feature: Feature) -> Chain {
    let (method, path) = feature.probe_path();
    Chain {
        declared: Step::Pass,
        probe: if capability::endpoint_declared(caps, method, path) {
            Step::Pass
        } else {
            Step::Fail
        },
        gate: match capability::gate_feature(caps, feature) {
            Gate::Enabled => Step::Pass,
            Gate::Disabled { .. } | Gate::DisabledText { .. } | Gate::Unknown => Step::Fail,
        },
    }
}

/// ② 那一步的 `METHOD /path` 文案（取自 `Feature::probe_path`）。
pub fn probe_label(feature: Feature) -> String {
    let (method, path) = feature.probe_path();
    format!("{method} {path}")
}

/// ③ 那一步的人话后缀：gate 给的理由原文只取 `disabled_text` 这一条通道。
pub fn gate_detail(caps: &Capabilities, feature: Feature) -> String {
    match capability::gate_feature(caps, feature) {
        Gate::Enabled => String::new(),
        Gate::Disabled { code, reason } => capability::disabled_text(code, &reason.message),
        Gate::DisabledText { code, message } => capability::disabled_text(code, &message),
        Gate::Unknown => "16 行里没有这个模块".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// demo 的三条：设备一路绿；元素库断在③；选择断在③。
    ///
    /// main 把元素库全名登记成 `Element_Core` 之后，真引擎上元素库**不再断③**（这是
    /// main 的修复，链路必须如实画绿）。这里用老引擎的 `elements` 短名快照钉住
    /// demo 当初「断③」的画法，同时补一条「新引擎全绿」的断言，两条都不丢。
    #[test]
    fn demo_chains() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": {"name": "nous", "version": "0.1.41"},
            "runtime": {"provider": {"kind": "real"}},
            "modules": [
                {"name": "Device", "enabled": true,
                 "endpoints": ["GET /v1/device", "GET /v1/selection"]},
                {"name": "lib_only", "enabled": true,
                 "endpoints": ["GET /v1/elements"]},
            ],
        }))
        .unwrap();
        assert_eq!(chain(&caps, Feature::Device).broken_at(), None);
        // demo 快照：没有叫 elements / Element_Core 的模块 → 断在③。
        assert_eq!(chain(&caps, Feature::Elements).broken_at(), Some(3));
        assert_eq!(chain(&caps, Feature::Selection).broken_at(), Some(3));
        assert!(gate_detail(&caps, Feature::Selection).contains("16 行里没有"));

        // main 改名后真引擎报 `Element_Core`（已登记）→ 全绿，链路照实画。
        let new_caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": {"name": "nous", "version": "0.1.44"},
            "runtime": {"provider": {"kind": "real"}},
            "modules": [{
                "name": "Element_Core", "enabled": true,
                "endpoints": ["GET /v1/elements"]
            }],
        }))
        .unwrap();
        assert_eq!(chain(&new_caps, Feature::Elements).broken_at(), None);
    }
}
