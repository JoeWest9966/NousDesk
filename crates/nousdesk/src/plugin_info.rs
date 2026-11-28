//! Desk#25 · 复制插件信息：预览 → 复制，**只复制客户端已知字段**。
//!
//! 定稿 A：仓库 / 源码路径 / plugin.toml / HEAD 不写（demo 里那些来自抓源码树，
//! 不是 `/v1/*` 的回包，贴出去会过期）。缺的字段整行不出现，不写「—」、不解释。
//! 文案只在这里拼一次，预览与剪贴板是同一串。

use nous_engine::Module;

use crate::update_check::Story;

/// 拼出那一段 markdown。所有可选字段缺了就跳过整行。
pub fn plugin_info_text(
    module: &Module,
    enabled: bool,
    story: &Story<'_>,
    engine_version: &str,
    contract: u32,
) -> String {
    let vendor = module.vendor.as_deref().filter(|v| !v.is_empty());
    let mut lines = Vec::new();
    let title = match vendor {
        Some(vendor) => format!("# {} · {}", module.name, vendor),
        None => format!("# {}", module.name),
    };
    lines.push(title);
    lines.push(format!("- 状态：{}", if enabled { "启用" } else { "未启用" }));

    // 版本：当前版本来自 capabilities；「最新」是版本对照那套结论的原文，不另算。
    // 版本对照端点缺席时整行不出现（客户端连「最新版本」这一列都没有）。
    if !matches!(story, Story::NoEndpoint) {
        let current = module.version.as_deref().unwrap_or(engine_version);
        let latest = match story {
            Story::Outdated { current, latest } => Some(format!("{current} → {latest}（有新版）")),
            Story::UpToDate { current } => Some(format!("{current}（已是最新）")),
            Story::NotInManifest { .. } => Some("仓库清单里没有这个模块".to_string()),
            Story::NoOwnVersion { latest } => Some(format!("{latest}（没有自报版本，不比较）")),
            Story::Unparsable { current, latest } => {
                Some(format!("{current} / {latest}（版本号不是 X.Y.Z，不比较）"))
            }
            Story::Unavailable | Story::Loading => None,
            Story::NoEndpoint => unreachable!(),
        };
        if let Some(latest) = latest {
            lines.push(format!("- 版本：v{current}（仓库最新 {latest}）"));
        } else {
            lines.push(format!("- 版本：v{current}"));
        }
    }

    // 类型 / 层 / 必需：整行只在至少一项有值时出现，缺的那一项不写占位。
    let mut triple = Vec::new();
    if let Some(kind) = module.kind.as_deref().filter(|v| !v.is_empty()) {
        triple.push(("类型", kind));
    }
    if let Some(layer) = module.layer.as_deref().filter(|v| !v.is_empty()) {
        triple.push(("层", layer));
    }
    if let Some(required) = module.required {
        triple.push(("必需", if required { "是" } else { "否" }));
    }
    if !triple.is_empty() {
        let joined = triple
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(" / ");
        lines.push(format!("- {joined}"));
    }

    if let Some(crate_name) = module.crate_name.as_deref().filter(|v| !v.is_empty()) {
        lines.push(format!("- crate：{crate_name}"));
    }
    lines.push(format!("- 端点：{} 条", module.endpoints.len()));
    lines.push(format!("- 引擎：{engine_version} · contract {contract}"));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module() -> Module {
        serde_json::from_value(serde_json::json!({
            "name": "Device", "vendor": "Nous", "enabled": true,
            "version": "0.11.0", "kind": "编译期", "layer": "app", "required": true,
            "crate": "nous-device", "endpoints": ["GET /v1/device", "GET /v1/models"],
            "repo": "https://example.invalid/repo", "head": "deadbeef",
        }))
        .unwrap()
    }

    #[test]
    fn only_client_known_fields_are_copied() {
        let text = plugin_info_text(&module(), true, &Story::NoEndpoint, "0.1.41", 1);
        assert!(text.starts_with("# Device · Nous\n"));
        for forbidden in ["https://example.invalid", "deadbeef", "plugin.toml", "源码路径"] {
            assert!(!text.contains(forbidden), "{forbidden} 不该出现在复制文本里");
        }
        assert!(text.contains("- 类型 编译期 / 层 app / 必需 是"));
        assert!(text.contains("- 端点：2 条"));
        assert!(!text.contains("仓库最新"));
    }

    #[test]
    fn absent_fields_drop_the_whole_line() {
        let bare: Module = serde_json::from_value(serde_json::json!({
            "name": "env", "enabled": true, "endpoints": [],
        }))
        .unwrap();
        let text = plugin_info_text(&bare, true, &Story::NoEndpoint, "0.1.41", 1);
        assert_eq!(text, "# env\n- 状态：启用\n- 端点：0 条\n- 引擎：0.1.41 · contract 1");
        assert!(!text.contains('—'), "没有的字段整行不出现，不写破折号");
    }

    #[test]
    fn latest_comes_from_the_one_story() {
        let text = plugin_info_text(
            &module(),
            false,
            &Story::Outdated { current: "0.11.0", latest: "0.12.0" },
            "0.1.41",
            1,
        );
        assert!(text.contains("- 版本：v0.11.0（仓库最新 0.11.0 → 0.12.0（有新版））"));
        assert!(text.contains("- 状态：未启用"));
    }
}
