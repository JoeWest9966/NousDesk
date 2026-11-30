//! `GET /v1/capabilities` 的强类型形状。
//!
//! 未知字段一律用 `serde_json::Value` / `#[serde(flatten)] extra` 收着原样透传；
//! **不许** `deny_unknown_fields` —— 引擎加字段这边不该编译不过。
//! 这里的规则只有「引擎说了什么」，不判断功能能不能用（那在 `capability.rs`）。

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Capabilities {
    /// 合同主版本。不匹配由 UI 出横幅，不做降级猜测。
    pub contract: u32,
    pub server: Server,
    pub modules: Vec<Module>,
    pub runtime: Runtime,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl Capabilities {
    /// 附件上传（Desk#63 / demo 08-B 的「转附件」）开没开。
    ///
    /// **内核还没有 `POST /v1/resources`**（`wire.md` 的「合同外调用」里也没有这条），
    /// 所以这里读的是内核将来会在 `/v1/capabilities` 顶层声明的那一位：
    ///
    /// ```json
    /// { "resources": { "upload": true } }
    /// ```
    ///
    /// 缺省 `false` —— 老引擎、以及还没落地这条端点的内核，一律按「没有」处理。
    /// 客户端不许把「没声明」猜成「大概能用」：那会让按钮亮着、点下去 404（Desk#17 的老毛病）。
    ///
    /// 只读 `extra`，不在这里新加强类型字段：形状定死之前加 `struct` 等于替内核决定
    /// 回包（AGENTS「未知字段用 `serde_json::Value` 收着原样透传」）。
    pub fn resources_upload(&self) -> bool {
        self.extra
            .get("resources")
            .and_then(|r| r.get("upload"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub name: String,
    pub version: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Module {
    pub name: String,
    pub enabled: bool,
    /// 引擎声明的端点清单。**这里只解析与透传，不拿它做客户端路由自检** ——
    /// 那份比对（拿 `/v1/_routes` 的真快照当夹具）由 Desk #14 接手；
    /// 在此之前别在这里半途加一个「声明了但没有调用」的草率判定。
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub reason: Option<Reason>,
    /// Nous#88 的可选展示字段。老引擎没有 → `None`，UI 降级到 server.version /「—」，
    /// 不阻塞协议层解析，也不把这些字段当功能判定。
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(rename = "crate", default)]
    pub crate_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// 出品方（规则 10）："nous" / "data" …；老引擎没有这个字段 → None。
    #[serde(default)]
    pub vendor: Option<String>,
    /// Nous#95：模块启停覆写的来源。`manifest` = 发行清单原值，`override` = 运行时覆写。
    /// 老引擎没有这个字段 → `None`，UI 按 capabilities 报的 `enabled` 原样显示。
    #[serde(default)]
    pub enabled_source: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `GET /v1/modules/graph` 的回包：模块级的 crate 依赖图（内核
/// `About_Modules` 插件把它当**只读投影**发出来；内核 #99 之前叫
/// `AboutME_ModuleRelationshipNetwork`）。
///
/// 三条边界，别在这里越过去：
/// 1. **只表达 crate 边**（`plugin.toml [requires]`）。语义依赖（「Extend 要靠 env 给
///    路径」）内核里没有字段，这边也不许「大概补一条」。
/// 2. 边的两端是**模块全名**（与 `Capabilities::modules[].name` 同一套字面量）；
///    `via` 才是被用到的包名。名字 → 中文之类的事在客户端一张表都没有（规则 9）。
/// 3. `unmapped` 是「被依赖、但没有对应模块」的包名清单 —— 图不完整时要说出来，
///    不能静默丢。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleGraph {
    /// 生成本图的引擎版本（构建期内嵌的那份清单对应的 release）。
    #[serde(default)]
    pub generated_for: String,
    #[serde(default)]
    pub nodes: Vec<String>,
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
    /// 节点的册页（引擎 0.1.43 起）。**老引擎没有这个键** → 空表，调用方按「没有册页」
    /// 降级成 `—`，不报错、也不拿 `capabilities` 里的东西硬凑。
    #[serde(default)]
    pub node_info: Vec<GraphNodeInfo>,
    #[serde(default)]
    pub unmapped: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// 一个节点的册页（`ModuleGraph::node_info` 的一项）。
///
/// 它存在的理由：`/v1/capabilities` 只收录**自带端点**的模块，图里的依赖层库在那里
/// 没有条目。这几格引擎从各自 `plugin.toml` 原样抄出来 —— 缺清单的字段是**空串**，
/// 而空串只有一个含义「清单里确实没写」。所以取用方判空：空串一律当没有（`—`），
/// 不许用引擎版本或别的什么顶上。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphNodeInfo {
    pub name: String,
    /// 层（`kernel` / `platform` / `app` / `dev`）。
    #[serde(default)]
    pub layer: String,
    /// 插件自己的版本（规则 8）。可能是空串：清单没写版本。
    #[serde(default)]
    pub version: String,
    /// 提供它的包名（`plugin.toml` 的 `crate`）。字段名转写：`crate` 是 Rust 关键字。
    #[serde(default, rename = "crate")]
    pub crate_name: String,
    /// 出品方（规则 10）。
    #[serde(default)]
    pub vendor: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphEdge {
    /// 依赖方（模块全名）。
    pub from: String,
    /// 被依赖方（模块全名）。
    pub to: String,
    /// 这条边来自哪个包名（`plugin.toml [requires]` 的键）。老引擎可能没有 → 空串。
    #[serde(default)]
    pub via: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// `reason.code` 四值封闭；未知值不解析成第五个变体 —— 老客户端不该因为服务端加了
/// 一个 code 就崩。未知值按「不可用 + 显示 message」处理，分支只在 `capability.rs` 里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    NotImplemented,
    DisabledByManifest,
    Frozen,
    NeedsCredentials,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reason {
    pub code: ReasonCode,
    /// 给人看的文案。**只显示不解析** —— 改文案不许改行为。
    pub message: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Runtime {
    #[serde(default)]
    pub provider: Provider,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Provider {
    /// `false` 时输入**不灰**，只在发送前提示「没配凭证会 503」。
    #[serde(default)]
    pub configured: bool,
    /// `faux` = 演示模式（标题栏角标）。缺字段按 `real` 处理 —— 老引擎不能因此挂角标。
    #[serde(default = "default_provider_kind")]
    pub kind: String,
    #[serde(default)]
    pub message: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

fn default_provider_kind() -> String {
    "real".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_capabilities_shape_and_keeps_unknown_fields() {
        let body = serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.0", "build": "abc" },
            "modules": [
                { "name": "sessions", "enabled": true,
                  "endpoints": ["GET /v1/sessions"], "newField": 7 },
                { "name": "presets", "enabled": false,
                  "reason": { "code": "not_implemented", "message": "还没做", "hint": "x" } }
            ],
            "runtime": { "provider": {
                "configured": false, "kind": "faux", "message": "假回复", "newKey": true
            }, "future": 1 },
            "services": [{ "name": "engine", "base": "http://127.0.0.1:1" }]
        });
        let caps: Capabilities = serde_json::from_value(body).unwrap();
        assert_eq!(caps.contract, 1);
        assert_eq!(caps.server.version, "0.1.0");
        assert_eq!(caps.server.extra["build"], "abc");
        assert_eq!(caps.modules[0].endpoints, vec!["GET /v1/sessions"]);
        assert_eq!(caps.modules[0].extra["newField"], 7);
        assert_eq!(caps.modules[1].reason.as_ref().unwrap().code, ReasonCode::NotImplemented);
        assert_eq!(caps.modules[1].reason.as_ref().unwrap().extra["hint"], "x");
        assert_eq!(caps.runtime.provider.kind, "faux");
        assert!(!caps.runtime.provider.configured);
        assert_eq!(caps.runtime.provider.extra["newKey"], true);
        assert_eq!(caps.runtime.extra["future"], 1);
        assert_eq!(caps.extra["services"][0]["name"], "engine");
    }

    /// #18 / Nous#88：`modules[]` 的六个展示字段是可选的。
    /// 老引擎没有这些字段时不许反序列化失败，要能一路走到 UI 的降级显示。
    #[test]
    fn module_optional_display_fields_default_when_absent() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.3" },
            "modules": [
                { "name": "old", "enabled": true, "endpoints": [] },
                { "name": "new", "enabled": true, "endpoints": [],
                  "version": "0.2.0", "kind": "编译期", "layer": "app",
                  "required": true, "crate": "nous-new", "description": "新模块",
                  "vendor": "data" }
            ],
            "runtime": { "provider": { "configured": false } }
        }))
        .unwrap();
        let old = &caps.modules[0];
        assert!(old.version.is_none() && old.kind.is_none() && old.layer.is_none());
        assert!(old.required.is_none() && old.crate_name.is_none() && old.description.is_none());
        assert_eq!(old.vendor, None, "老引擎没有 vendor 字段必须解析成 None");
        let new = &caps.modules[1];
        assert_eq!(new.version.as_deref(), Some("0.2.0"));
        assert_eq!(new.kind.as_deref(), Some("编译期"));
        assert_eq!(new.layer.as_deref(), Some("app"));
        assert_eq!(new.required, Some(true));
        assert_eq!(new.crate_name.as_deref(), Some("nous-new"));
        assert_eq!(new.description.as_deref(), Some("新模块"));
        assert_eq!(new.vendor.as_deref(), Some("data"));
    }

    #[test]
    fn missing_provider_kind_defaults_to_real() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.0" },
            "modules": [],
            "runtime": { "provider": { "configured": false, "message": "没凭证" } }
        }))
        .unwrap();
        assert_eq!(caps.runtime.provider.kind, "real");
    }

    /// Desk#63 / 08-B：附件上传的门只认引擎声明的 `resources.upload`。
    ///
    /// 今天的内核没有 `POST /v1/resources`（也就不声明它）—— 所以缺省必须是 `false`：
    /// 判成 `true` 就是“按钮亮着、点下去 404”。等内核落地后，这一条测试反过来钉住的
    /// 就是“声明了才开”。
    #[test]
    fn resources_upload_defaults_to_false_and_follows_the_declaration() {
        let base = serde_json::json!({
            "contract": 1,
            "server": { "name": "nous", "version": "0.1.0" },
            "modules": [],
            "runtime": { "provider": { "configured": false } }
        });
        let caps: Capabilities = serde_json::from_value(base.clone()).unwrap();
        assert!(!caps.resources_upload(), "引擎没声明时必须是 false");

        // 声明成 false / 非布尔 / 半边字段：一律按没有。
        for declared in [
            serde_json::json!({ "resources": { "upload": false } }),
            serde_json::json!({ "resources": { "upload": "true" } }),
            serde_json::json!({ "resources": {} }),
            serde_json::json!({ "resources": null }),
            serde_json::json!({ "upload": true }),
        ] {
            let mut body = base.clone();
            body.as_object_mut()
                .unwrap()
                .extend(declared.as_object().unwrap().clone());
            let caps: Capabilities = serde_json::from_value(body).unwrap();
            assert!(!caps.resources_upload(), "{declared} 不该算“有上传接口”");
        }

        // 真声明了才开。
        let mut body = base;
        body.as_object_mut().unwrap().insert(
            "resources".into(),
            serde_json::json!({ "upload": true, "future": "x" }),
        );
        let caps: Capabilities = serde_json::from_value(body).unwrap();
        assert!(caps.resources_upload());
        assert_eq!(caps.extra["resources"]["future"], "x", "未知字段原样透传");
    }
}
