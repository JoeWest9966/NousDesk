//! Desk#25 · 02 只看有问题的 + 14 启停：状态机与判定，纯逻辑。
//!
//! 判定**不写第二套**：「有新版 / 不在清单」只认 [`crate::update_check::Story`]；
//! 能力链路只认 [`crate::capability`]；这里只把它们变成「哪些行留下」与
//! 「开关该不该灰、灰的理由」。UI 负责画，不负责再判一次。

use nous_engine::Module;

use crate::update_check::Story;

/// 一条模块在汇总 / 筛选里的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleFlags {
    pub disabled: bool,
    pub outdated: bool,
    /// 仓库清单里没有这个模块（`Story::NotInManifest`），或版本检查没结论。
    pub missing: bool,
}

impl ModuleFlags {
    pub fn problematic(self) -> bool {
        self.disabled || self.outdated || self.missing
    }
}

/// 一条结论：只有 `Story::Outdated` 才算「有新版」；`NotInManifest` 才叫「不在清单」。
/// `Unavailable` / `NoEndpoint` / `Loading` 是「不知道」，不冒充「没有」——
/// 但它们也不把整张表染成红色（筛选开时留空，汇总不报假数）。
pub fn flags(module: &Module, story: &Story<'_>) -> ModuleFlags {
    ModuleFlags {
        disabled: !module.enabled,
        outdated: matches!(story, Story::Outdated { .. }),
        missing: matches!(story, Story::NotInManifest { .. }),
    }
}

/// 开关的三种可用状态。必填与老引擎都在**这里**判一次，UI 只显示文案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleState {
    /// 真开关：可点。
    On(bool),
    /// `required:true`：不能停。
    Required,
    /// 老引擎没有启停端点：退回灰开关。
    Unsupported,
}

impl ToggleState {
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::On(_) => None,
            Self::Required => Some("必需模块，不能停"),
            Self::Unsupported => Some("这版引擎不支持启停"),
        }
    }
}

/// `endpoint` 出现即为新引擎契约（ Nous#95 的 `POST /v1/modules/{name}/enabled`）。
/// 判据只有一处：路由清单里有没有这条端点；老引擎没有 404 且无 `error` 字段，
/// 所以这里把「端点声明」当唯一依据，不靠试打猜。
pub fn toggle_state(module: &Module, endpoint_supported: bool) -> ToggleState {
    if !endpoint_supported {
        return ToggleState::Unsupported;
    }
    if module.required == Some(true) {
        return ToggleState::Required;
    }
    ToggleState::On(module.enabled)
}

/// 启停端点在 capabilities 里**归到哪个模块不可假设**：老 faux 产物归 `server`，
/// Nous#95 真产物归 `Device`（实测 `POST /v1/modules/:name/enabled` 在 Device 那一行）。
/// 只认「有没有任意模块声明了这条端点」，不写死模块名。
pub fn module_toggle_supported(caps: &nous_engine::Capabilities) -> bool {
    caps.modules.iter().any(|m| {
        m.endpoints.iter().any(|e| {
            let mut parts = e.split_whitespace();
            parts.next() == Some("POST")
                && parts.next().is_some_and(|path| {
                    let p = path.trim_start_matches('/');
                    p.starts_with("v1/modules/") && p.ends_with("/enabled")
                })
        })
    })
}

/// 服务端 404 `module_disabled` 的 body 判定：空 body = 老引擎没有这个端点。
/// 与 `EngineError::Engine { status: 404, body }` 的 `body` 原文对接，只判有无 `error` 字段。
pub fn old_engine_404(body: Option<&str>) -> bool {
    match body.and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok()) {
        Some(value) => value.get("error").is_none(),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(enabled: bool, required: Option<bool>) -> Module {
        serde_json::from_value(serde_json::json!({
            "name": "Demo", "enabled": enabled, "required": required,
        }))
        .unwrap()
    }

    fn ready(name: &str, latest: Option<&str>) -> crate::update_check::UpdateCheck {
        let mut check = crate::update_check::UpdateCheck::default();
        let epoch = check.begin(false).unwrap();
        let json = serde_json::json!({
            "available": true, "modules": [
                {"name": name, "current": "0.1.0", "currentSource": "module", "latest": latest}
            ], "missing": [], "onlyInManifest": [], "error": null,
        });
        check.finish(epoch, Ok(serde_json::from_value(json).unwrap()));
        check
    }

    #[test]
    fn only_outdated_and_missing_are_problems() {
        let m = module(false, None);
        let check = ready("Demo", Some("0.2.0"));
        let f = flags(&m, &check.story("Demo"));
        assert_eq!(f, ModuleFlags { disabled: true, outdated: true, missing: false });
        assert!(f.problematic());

        let check = ready("Other", Some("0.2.0"));
        let f = flags(&m, &check.story("Demo"));
        assert_eq!(f, ModuleFlags { disabled: true, outdated: false, missing: false });
    }

    #[test]
    fn toggle_reasons_are_unique() {
        let normal = module(true, Some(false));
        assert_eq!(toggle_state(&normal, true), ToggleState::On(true));
        let required = module(true, Some(true));
        assert_eq!(toggle_state(&required, true), ToggleState::Required);
        assert_eq!(toggle_state(&required, false), ToggleState::Unsupported, "老引擎优先");
        assert_eq!(toggle_state(&normal, false).reason(), Some("这版引擎不支持启停"));
    }

    #[test]
    fn toggle_support_does_not_assume_the_owner_module() {
        let caps: nous_engine::Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1, "server": {"name": "nous", "version": "0.1.41"},
            "runtime": {"provider": {"kind": "real"}},
            "modules": [
                {"name": "Device", "enabled": true,
                 "endpoints": ["POST /v1/modules/:name/enabled"]},
            ],
        }))
        .unwrap();
        assert!(module_toggle_supported(&caps), "真内核把端点归在 Device 上");
        let old: nous_engine::Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1, "server": {"name": "nous", "version": "0.1.41"},
            "runtime": {"provider": {"kind": "real"}},
            "modules": [{"name": "Device", "enabled": true, "endpoints": []}],
        }))
        .unwrap();
        assert!(!module_toggle_supported(&old), "老引擎没有这条端点");
    }

    #[test]
    fn empty_404_is_old_engine_but_typed_error_is_not() {
        assert!(old_engine_404(None));
        assert!(old_engine_404(Some("")));
        assert!(!old_engine_404(Some(r#"{"error":"unknown_module"}"#)));
        assert!(!old_engine_404(Some(r#"{"error":"module_disabled","module":"Device"}"#)));
    }
}
