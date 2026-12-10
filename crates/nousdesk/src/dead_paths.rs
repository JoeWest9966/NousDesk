// 静态台账：生产代码不读，单测逐条核对；`#[allow(dead_code)]` 是有意的。
#![allow(dead_code)]
//! 死路径白名单：客户端会打、但引擎 `meta::ROUTES` 没有的路径，逐条处置。
//!
//! **每条只有三种处置**（`Desk#13`）：
//! - `等票`：引擎侧已开票，客户端保持原样；**票号必填**，空号 = 非法。
//! - `灰`：入口保留、不可点，理由来自 `capabilities.reason.message`（不许自编）。
//! - `删`：入口与代码一起删掉；这里只留一行账，不许留「以后会好」。
//!
//! 这张表是静态的「合同外调用」账本。`rg -n '"v1/[a-z]' crates/nous-engine/src`
//! 里出现、又不在本表和引擎路由里的路径，就是偷偷复活的一条死调用。

/// 处置。翻译成 `&'static str` 供表和测试共用，别在比较处写中文字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    WaitTicket,
    Gray,
    Removed,
}

impl Disposition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WaitTicket => "等票",
            Self::Gray => "灰",
            Self::Removed => "删",
        }
    }
}

/// 一行账：方法 + 路由模板 + 处置 + 票号（`等票` 必填，其余用 `None`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadPath {
    pub method: &'static str,
    pub path: &'static str,
    pub disposition: Disposition,
    pub ticket: Option<&'static str>,
}

impl DeadPath {
    pub const fn wait(method: &'static str, path: &'static str, ticket: &'static str) -> Self {
        Self { method, path, disposition: Disposition::WaitTicket, ticket: Some(ticket) }
    }

    pub const fn gray(method: &'static str, path: &'static str) -> Self {
        Self { method, path, disposition: Disposition::Gray, ticket: None }
    }

    pub const fn removed(method: &'static str, path: &'static str) -> Self {
        Self { method, path, disposition: Disposition::Removed, ticket: None }
    }
}

/// 死路径族（与 `/var/tmp/audit/D-desk.md` §2.5 逐条对齐；条目随引擎落活而减少）。
///
/// `等票` / `灰` / `删` 的交叉口径按票面：presets 等 `Desk#11`、combos 等 `#61`、
/// archive 与 sessions/{archive,purge} 灰、三仓的文件面已随 Nous 0.1.8 落活
/// （移进 `ENGINE_ROUTES`）、触发器工程面随 Nous#95 落活、
/// 只有旧拓扑 `/{op}` 与 `旧面板 REST 路径` 是删。能力型端点一律不删。
///
/// `#77`：`sessions/{config}`（配置写）与 `fs/dirs`（目录读）端点早已落活，
/// 从灰账移除并移回 `ENGINE_ROUTES`。
pub const DEAD_PATHS: &[DeadPath] = &[
    // presets 旧 18 条（含 `{op}` / `categories` 泛化）已随 Desk#11 从客户端消失。
    // 台账对应条目整块删除 —— 不改成第四种状态（brief / AGENTS.md）。
    // 发布预留（Nous#75）：私库 git 写端点，夹具里还没有，等票。
    DeadPath::wait("POST", "v1/repos/presets/commit", "Nous#75"),
    DeadPath::wait("GET", "v1/repos/presets/history", "Nous#75"),
    // combos 已落活路由（`GET /v1/combos/{section}` + `PATCH /v1/combos/{section}/{name}`，
    // 见 `ENGINE_ROUTES`）：旧版的 `GET /v1/combos` 与 `POST /v1/combos/:name/:action`
    // 已从客户端消失，台账那两条整块删除。
    // 三仓的 `create/files/file/publish` 与 `GET /v1/extensions` 已在引擎 0.1.8 落活
    // （Nous#75 那批，见 `ENGINE_ROUTES`）—— 从等票台账移走；`/ {op}` 三条旧拓扑化石
    // 仍是删，留在下面。
    DeadPath::removed("POST", "v1/skills/{op}"),
    DeadPath::removed("POST", "v1/prompts/{op}"),
    DeadPath::removed("POST", "v1/extensions/{op}"),
    // triggers 的工程面（Nous#95）已随 0.1.12 落活：`/v1/trigger-projects/*` 13 条
    // 移进 `ENGINE_ROUTES`，死路径台账整块删除 —— 不改成第四种状态。
    // archive 2 —— 灰（Nous#67 落真后翻活）
    DeadPath::gray("GET", "v1/archive"),
    DeadPath::gray("POST", "v1/archive/{id}/restore"),
    // sessions/{archive,purge} 2 —— 灰（等 Nous#64 / #67）
    DeadPath::gray("POST", "v1/sessions/{id}/archive"),
    DeadPath::gray("POST", "v1/sessions/{id}/purge"),
    // reset（Desk-A6 / #85）：Desk 侧客户端已写好（`EngineClient::reset_session`），
    // 引擎侧只有库面（`features.reset = false`，没有 /v1 入口）—— 等上游接线
    // （#137 收口时未含 HTTP 面）。接线翻 true 后从等票台账移进 ENGINE_ROUTES。
    DeadPath::wait("POST", "v1/sessions/{id}/reset", "Nous#137"),
    // 「转附件」Desk#73 已随 Nous#123 落活（三条移进 `ENGINE_ROUTES`，客户端这半也接上）；
    // `GET v1/fs/dirs` 也已在 #77 从灰账移进 `ENGINE_ROUTES`（Nous#68 时期的老账）。
    // 两条都不留。
    // presets 的 `{op}`（archive/restore/purge）与 `categories` 同属上面 18 条
    // 等票族；这里按模板去重，不重复计数。
    // 旧面板 REST 路径 5 —— 删（旧面板客户端整文件删）
    DeadPath::removed("GET", "api/overview"),
    DeadPath::removed("GET", "api/conversations"),
    DeadPath::removed("GET", "api/conversation"),
    DeadPath::removed("GET", "api/cost"),
    DeadPath::removed("GET", "api/health"),
];

/// 引擎 `meta::ROUTES` 里已被客户端认识的路由（含 #12 的 3 条 stats、
/// `presets` 新契约模板）。Desk#14 后这张表与 `DEAD_PATHS` 一起是
/// `capability.rs` 的唯一路径来源；与夹具逐条核对。
/// 路由模板统一写 `{id}` / `{section}` 形态，与 capabilities 的 endpoints 一致。
pub const ENGINE_ROUTES: &[(&str, &str)] = &[
    ("GET", "v1/plugins/{name}/readme"),
    // 内核 `About_Modules`（旧名 `AboutME_ModuleRelationshipNetwork`，Nous#99 改名）：
    // 模块级依赖图（Desk 插件页「关系」）。
    ("GET", "v1/modules/graph"),
    // 同一个插件的第二条端点：模块「当前版本 vs 仓库最新版本」（Nous#94，Desk#22）。
    // 内核那条分支还没合并 → 夹具这条是**手加**，合并部署后复核（与 graph 当初一样）。
    ("GET", "v1/modules/updates"),
    // Nous#95 / Desk#25：真启停开关。内核分支未并 main 时夹具是手加的，部署后复核。
    ("POST", "v1/modules/{name}/enabled"),
    ("GET", "v1/sessions"),
    ("GET", "v1/unread"),
    // Nous#123 / Desk#73：附件（裸字节上传 + 元数据）。D4（评审）：`resource_meta`
    // 已经接上气泡卡片的 bytes/mime；`/content` 没有调用点，不登记。
    ("POST", "v1/resources"),
    ("GET", "v1/resources/{id}"),
    ("POST", "v1/read/{id}"),
    ("GET", "v1/machines"),
    ("GET", "v1/models"),
    // Desk#17 / Nous#65：目标引擎 integration/recovery 有这条写端点（线上 0.1.3 没有，
    // 由 capabilities 的 endpoints 门控，UI 灰掉）。
    ("PUT", "v1/default"),
    ("POST", "v1/sessions"),
    ("GET", "v1/sessions/{id}/entries"),
    ("POST", "v1/sessions/{id}/messages"),
    ("GET", "v1/sessions/{id}/events"),
    // #79 / Nous#139（B2）：signal 投递。审批门与 park 唤醒都走这一条；门是
    // `capabilities.agent.features.signals`（`Feature::Signals`），不是 Sessions 模块。
    ("POST", "v1/tasks/{id}/signal"),
    ("POST", "v1/sessions/{id}/abort"),
    ("POST", "v1/sessions/{id}/fork"),
    ("POST", "v1/sessions/{id}/rename"),
    ("POST", "v1/sessions/{id}/pin"),
    // #77：配置写 `POST /v1/sessions/:id/config` 早已落活，从死路径账本移回活路由表。
    ("POST", "v1/sessions/{id}/config"),
    // Desk-A6R1（#93）：上下文**条目级排除**（exclude / restore）随内核 Nous#167 落活
    // （`_routes` 与 `agent.features.contextExclusions=true` 在 0.1.50 build bb04cfac 上
    // 同时为真，夹具已整份重抓）。从等票台账搬到这里 —— 不改成第四种状态。
    ("POST", "v1/sessions/{id}/context/exclusions"),
    ("GET", "v1/device"),
    // #77：目录页读面 `GET /v1/fs/dirs` 早已落活（Nous#68 的老账误记灰），从死路径账本移回活路由表。
    ("GET", "v1/fs/dirs"),
    ("GET", "v1/selection"),
    ("POST", "v1/selection"),
    ("GET", "v1/skills"),
    // Nous 0.1.8：三个编辑页的文件面（清单 / 读写 / 新建 / 发布）。
    ("GET", "v1/skills/files"),
    ("GET", "v1/skills/file"),
    ("PUT", "v1/skills/file"),
    ("POST", "v1/skills/create"),
    ("POST", "v1/skills/publish"),
    ("POST", "v1/skills/duplicate"),
    ("GET", "v1/prompts"),
    ("GET", "v1/prompts/files"),
    ("GET", "v1/prompts/file"),
    ("PUT", "v1/prompts/file"),
    ("POST", "v1/prompts/create"),
    ("POST", "v1/prompts/publish"),
    ("POST", "v1/prompts/duplicate"),
    ("GET", "v1/extensions"),
    // Desk#42 / Nous#110：扩展引用扫描。内核端点尚未落地 → 夹具手加，等真产物复核。
    ("GET", "v1/extensions/refs"),
    // 元素库（Nous 侧 `crates/nous/server/src/elements.rs`）：两段 + 单条 + 写 + 补推。
    ("GET", "v1/elements"),
    ("GET", "v1/elements/{kind}"),
    ("GET", "v1/elements/{kind}/{id}"),
    ("PUT", "v1/elements/{kind}/{id}"),
    ("POST", "v1/elements/{kind}"),
    ("DELETE", "v1/elements/{kind}/{id}"),
    ("POST", "v1/elements/{kind}/{id}/lock"),
    ("POST", "v1/elements/push"),
    // 元素库包素材（`crates/nous-engine/src/media.rs`）：清单 + 两张取图（有 / 无配色）。
    ("GET", "v1/elements/packages/{package}/media"),
    ("GET", "v1/elements/packages/{package}/media/{layer}/{name}"),
    ("GET", "v1/elements/packages/{package}/media/{layer}/{color}/{name}"),
    ("GET", "v1/extensions/files"),
    ("GET", "v1/extensions/file"),
    ("PUT", "v1/extensions/file"),
    ("POST", "v1/extensions/create"),
    ("POST", "v1/extensions/publish"),
    // Nous 0.1.10：资源页恢复 TS 时代那一套要的读面。
    // 类别词表与 reload 早就在引擎里；私库的归档区读面是 0.1.10 新加的
    // （写面 archive/restore/purge 一直在，缺读 → 「归档了就再也看不见」）。
    ("GET", "v1/extensions/categories"),
    ("POST", "v1/extensions/reload"),
    // Desk#43 / Nous#111：只读五步探针。夹具 2026-12-05 手加、等真产物复核；
    // 它已在夹具（=活路由）里，不能同时进 DEAD_PATHS 的等票台账。
    ("POST", "v1/extensions/probe"),
    ("POST", "v1/extensions/duplicate"),
    ("GET", "v1/repos/extend/variants"),
    ("GET", "v1/repos/extend/archive"),
    // 合仓后类别就是目录：建 / 改名 / 删是私库的目录动作（同一条模板，四个仓）。
    ("POST", "v1/repos/{repo}/categories"),
    // 合仓后类别就是目录：建 / 改名 / 删是私库的目录动作。模板同时登记在
    // `CLIENT_PATHS` 里；这里登记具体的三个仓名，`every_engine_call_path_*`
    // 那几条按字面量逐条比（模板本身不在它的比法里）。夹具 2026-12-09 手加。
    ("POST", "v1/repos/skills/categories"),
    ("POST", "v1/repos/prompts/categories"),
    ("POST", "v1/repos/extend/categories"),
    ("POST", "v1/repos/presets/categories"),
    // 底部仓片（Desk#23）：每段的 git 状态 / 待提交单元。内核路由是 `{repo}` 模板，
    // 这里按客户端真会打的字面量逐仓登记（skills / prompts / extend）。
    // 上游追踪（内核 #77 的 12 条 + 本票补的 preview）：只挂 skills。
    ("GET", "v1/repos/skills/sources"),
    ("POST", "v1/repos/skills/sources"),
    ("GET", "v1/repos/skills/upstream"),
    ("POST", "v1/repos/skills/upstream/refresh"),
    ("POST", "v1/repos/skills/upstream/pin"),
    ("POST", "v1/repos/skills/upstream/check"),
    ("POST", "v1/repos/skills/upstream/sync"),
    ("GET", "v1/repos/skills/upstream/tree"),
    ("GET", "v1/repos/skills/upstream/file"),
    ("GET", "v1/repos/skills/upstream/files"),
    ("POST", "v1/repos/skills/upstream/preview"),
    ("GET", "v1/repos/skills/upstream/states"),
    // 订阅源头像 / 版本标签 / 轻量 check / 版本间 diff（Desk#30 / #34 / #75）。
    // 引擎那条路由是 `{repo}` 模板，这里按客户端真会打的仓名（只有 skills）登记。
    // 0.1.50 的真产物里这四条都在（`/v1/repos/:repo/upstream/...`）。
    ("GET", "v1/repos/skills/upstream/avatar"),
    ("GET", "v1/repos/skills/upstream/{id}/tags"),
    ("GET", "v1/repos/skills/upstream/{id}/check"),
    ("GET", "v1/repos/skills/upstream/diff"),
    ("POST", "v1/repos/skills/upstream/copy"),
    ("POST", "v1/repos/skills/upstream/adopt"),
    ("POST", "v1/repos/skills/upstream/purge"),
    ("GET", "v1/repos/skills/status"),
    ("GET", "v1/repos/prompts/status"),
    ("GET", "v1/repos/extend/status"),
    ("GET", "v1/repos/skills/pending"),
    ("GET", "v1/repos/prompts/pending"),
    ("GET", "v1/repos/extend/pending"),
    // Desk#67 / 内核 Nous#116：扩展发布历史 + 一键回滚。
    // `history` 内核本来就有（`{repo}` 模板）；`rollback` 是新的 —— 夹具手加、等真产物复核。
    ("GET", "v1/repos/extend/history"),
    ("POST", "v1/repos/extend/rollback"),
    // 仓片抽屉：只提交点名的路径（与整仓 publish 的区别就是范围）+ 文件级增删读面。
    ("POST", "v1/repos/skills/commit"),
    ("POST", "v1/repos/prompts/commit"),
    ("POST", "v1/repos/extend/commit"),
    ("GET", "v1/repos/skills/pending/diff"),
    ("GET", "v1/repos/prompts/pending/diff"),
    ("GET", "v1/repos/extend/pending/diff"),
    // 仓级生命周期：三个内容仓共用一套路由，仓名写在路径里而不是 `{repo}` 模板 ——
    // 台账要的是「客户端真会打的这一条」。
    ("POST", "v1/repos/extend/archive"),
    ("POST", "v1/repos/extend/restore"),
    ("POST", "v1/repos/extend/purge"),
    ("POST", "v1/extensions/category"),
    // 词表写面（Nous 0.1.18 起）与垃圾站读面 / 真删面：
    // 卸载之后源码目录只是搬进 `data/extend-trash/`，不列出来 = 卸载按钮等于删除。
    ("POST", "v1/extensions/categories"),
    ("GET", "v1/extensions/trash"),
    ("POST", "v1/extensions/trash/purge"),
    ("POST", "v1/repos/extend/variants/bind"),
    ("POST", "v1/repos/extend/variants/branch"),
    ("POST", "v1/repos/extend/variants/unbind"),
    ("POST", "v1/repos/extend/variants/publish"),
    ("POST", "v1/repos/extend/variants/prune"),
    ("POST", "v1/repos/skills/archive"),
    ("POST", "v1/repos/skills/restore"),
    ("POST", "v1/repos/skills/purge"),
    ("POST", "v1/repos/prompts/archive"),
    ("POST", "v1/repos/prompts/restore"),
    ("POST", "v1/repos/prompts/purge"),
    // Desk#14：recovery 夹具里没有 GET /v1/extensions，已从活路由移入死路径账本。
    ("GET", "v1/triggers"),
    ("POST", "v1/triggers/{code}/fire"),
    // Desk#65：流水账本。**老路径**（`GET /v1/triggers/{code}/fires` 从 #58 就在），
    // Nous#114 只是在同一路径上扩了回包（firedBy / event / params + counts + since 游标）——
    // 不新增路径，所以这条从死路径台账挪进活路由表（夹具里本来就有）。
    ("GET", "v1/triggers/{code}/fires"),
    // Nous#95：触发器工程面（n8qkkj 的宿主）13 条。与上面的定义面不是一层。
    ("GET", "v1/trigger-projects"),
    ("GET", "v1/trigger-projects/files"),
    ("GET", "v1/trigger-projects/file"),
    ("PUT", "v1/trigger-projects/file"),
    ("POST", "v1/trigger-projects/create"),
    ("POST", "v1/trigger-projects/publish"),
    ("POST", "v1/trigger-projects/archive"),
    ("POST", "v1/trigger-projects/restore"),
    ("POST", "v1/trigger-projects/purge"),
    ("GET", "v1/trigger-projects/categories"),
    ("POST", "v1/trigger-projects/categories"),
    ("POST", "v1/trigger-projects/category"),
    ("GET", "v1/trigger-projects/order"),
    ("PUT", "v1/trigger-projects/order"),
    ("POST", "v1/trigger-projects/sync"),
    // Desk#36：发布历史 + 一键回滚（引擎半边 Nous#107，内核未并 main 时夹具是手加的）。
    ("GET", "v1/trigger-projects/history"),
    ("POST", "v1/trigger-projects/rollback"),
    // Desk#66：清单校验（引擎半边 Nous#115）。与 publish 平级，不是 `/publish/validate`。
    ("POST", "v1/trigger-projects/validate"),
    // Desk#40：试跑（引擎半边 Nous#108）。跑工作区那一版；与 publish 平级。
    ("POST", "v1/trigger-projects/test"),
    // Desk#69：发布前的影响面（引擎半边 Nous#117）。名字是路径段 `{name}`，不是 query。
    ("GET", "v1/trigger-projects/{name}/preflight"),
    ("GET", "v1/capabilities"),
    // stats（Nous#62）：recovery 分支真有这三条，客户端可以打，不进死路径白名单。
    ("GET", "v1/stats/usage"),
    ("GET", "v1/stats/tasks"),
    ("GET", "v1/stats/db"),
    // 数据监控室六屏复原：明细读口（同属 stats 插件）。
    ("GET", "v1/stats/overview"),
    ("GET", "v1/stats/conversations"),
    ("GET", "v1/stats/conversation/{id}"),
    ("GET", "v1/stats/cost"),
    ("GET", "v1/stats/health"),
    // 服务端 presets 新契约路由（#60 / Desk#11）：夹具 12 条 + sections + order。
    // `PUT /v1/presets/{section}/order` 夹具里也在，之前 ENGINE_ROUTES 漏抄，补上。
    ("GET", "v1/presets/model"),
    ("GET", "v1/presets/{section}"),
    ("PUT", "v1/presets/{section}/order"),
    ("GET", "v1/presets/{section}/categories"),
    // 词表**写**面（`{op: add/rename/remove}`）：新建类别走它。夹具里模块名是
    // `presets-admin`，路由模板和读面同一条 —— 以前只抄了 GET，写面漏了。
    ("POST", "v1/presets/{section}/categories"),
    ("POST", "v1/presets/{section}/create"),
    // 编辑器校验：草稿发 `{spec}`，回 `{ok, errors, warnings, resolved}`（0.1.15 恢复）。
    ("POST", "v1/presets/{section}/validate"),
    ("GET", "v1/presets/{section}/{name}"),
    ("PUT", "v1/presets/{section}/{name}"),
    ("PATCH", "v1/presets/{section}/{name}"),
    ("DELETE", "v1/presets/{section}/{name}"),
    ("POST", "v1/presets/{section}/{name}/copy"),
    ("GET", "v1/presets/{section}/{name}/revisions"),
    ("GET", "v1/presets/{section}/{name}/revisions/{n}"),
    ("POST", "v1/presets/{section}/{name}/rollback"),
    // combos（Nous 0.1.7）：开关面按段取，旧的全局 GET 与 enable/disable 两条动作已取消。
    ("GET", "v1/combos/{section}"),
    ("PATCH", "v1/combos/{section}/{name}"),
    ("GET", "v1/_routes"),
];

/// 协议层实际拼出的路径模板（不含白名单），用于判据 1 的自动扫描。
/// 由 `nous-engine` 提供，UI 只读。
/// 协议层会打出去的全部路径：`EngineClient` 那张表 + 各自独立的小客户端
/// （置顶 / signal / 上游 / stats）。**只这一处**：任何测试都不许再自己拼一遍
/// —— 拼漏一条，那条死调用就能从哨兵底下走过去。
pub fn engine_call_paths() -> Vec<(&'static str, &'static str)> {
    nous_engine::client_paths()
        .iter()
        .chain(nous_engine::stats_paths())
        .chain(nous_engine::pin_paths())
        .chain(nous_engine::signal_paths())
        .chain(nous_engine::upstream_paths())
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 判据 3：每个 `灰` 路径的入口都必须拿得到一条理由（来自 capabilities）。
    /// 这里用真引擎的 `caps` 形状走一遍 `Desktop::dead_path_disabled_reason`
    /// 的纯映射，不许自写文案。
    #[test]
    fn gray_paths_have_a_capability_reason_channel() {
        let gray: Vec<_> = DEAD_PATHS
            .iter()
            .filter(|e| e.disposition == Disposition::Gray)
            .map(|e| e.path)
            .collect();
        assert_eq!(gray.len(), 4, "archive 2 + sessions/{{archive,purge}} 2");
        // 映射表覆盖这 4 条。转附件（Desk#73）与 fs/dirs / sessions/config（#77）
        // 都已落活，从灰账移走，不再列。
        for path in gray {
            assert!(
                matches!(path, "v1/archive" | "v1/archive/{id}/restore"
                    | "v1/sessions/{id}/archive" | "v1/sessions/{id}/purge"
                    ),
                "{path} 没有灰理由通道"
            );
        }
    }

    /// Desk#42：引用扫描端点必须同时进活路由表、客户端清单与夹具，
    /// 且按 extensions 前缀归到 Ext —— 前缀已覆盖，不许另开映射分支。
    /// Desk#67：发布历史 / 回滚两条必须在**同一张** `CLIENT_PATHS` 里（不另开小表 ——
    /// 两张表说同一件事，迟早会有一张没人改），且按 `repos/extend/` 前缀归到 `Ext`。
    #[test]
    fn ext_history_routes_are_registered_and_mapped_to_ext() {
        for (method, path) in [
            ("GET", "v1/repos/extend/history"),
            ("POST", "v1/repos/extend/rollback"),
        ] {
            assert!(
                ENGINE_ROUTES.iter().any(|(m, p)| *m == method && *p == path),
                "{method} {path} 没进活路由表"
            );
            assert!(
                engine_call_paths().iter().any(|(m, p)| *m == method && *p == path),
                "{method} {path} 没进 CLIENT_PATHS（只许这一张表）"
            );
            assert_eq!(
                crate::capability::feature_for_path(method, &format!("/{path}")),
                Some(crate::capability::Feature::Ext),
                "{method} {path} 该归 Ext"
            );
        }
    }

    #[test]
    fn ext_refs_route_is_registered_and_mapped_to_ext() {
        assert!(
            ENGINE_ROUTES.iter().any(|(m, p)| *m == "GET" && *p == "v1/extensions/refs"),
            "GET v1/extensions/refs 没进活路由表"
        );
        assert!(
            engine_call_paths().iter().any(|(m, p)| *m == "GET" && *p == "v1/extensions/refs"),
            "GET v1/extensions/refs 没进 CLIENT_PATHS"
        );
        assert_eq!(
            crate::capability::feature_for_path("GET", "/v1/extensions/refs"),
            Some(crate::capability::Feature::Ext),
        );
    }

    /// Desk-A6R1（#93）：上下文条目级排除的**已随内核 Nous#167 落活**。
    ///
    /// 三条一起钉（票面判据「死路径不计通过」）：
    /// 1. 不再是等票：台账里不许再挂它；
    /// 2. **必须**登记进 `ENGINE_ROUTES` 且与真产物夹具对得上 —— 夹具是 0.1.50
    ///    build bb04cfac 现抓的 192 条，里面确实有这条；
    /// 3. 路径归属仍然认得出来（`feature_for_path` 靠的就是这两张表），门是
    ///    `Feature::ContextExclusions`（能力级），不是 Sessions 模块门。
    #[test]
    fn context_exclusions_is_a_live_route_after_the_kernel_ticket() {
        assert!(
            !DEAD_PATHS
                .iter()
                .any(|e| e.method == "POST" && e.path == "v1/sessions/{id}/context/exclusions"),
            "内核 Nous#167 已落活，不许还挂在死路径台账里"
        );
        assert!(
            ENGINE_ROUTES
                .iter()
                .any(|(m, p)| *m == "POST" && *p == "v1/sessions/{id}/context/exclusions"),
            "落活后必须登记进活路由表，否则「夹具对表」会把它当成漏账"
        );
        for path in [
            "/v1/sessions/7/context/exclusions",
            "/v1/sessions/{id}/context/exclusions",
        ] {
            assert_eq!(
                crate::capability::feature_for_path("POST", path),
                Some(crate::capability::Feature::ContextExclusions),
                "{path} 的归属必须是能力级那条门"
            );
        }
    }

    #[test]
    fn wait_ticket_always_has_a_number() {
        for entry in DEAD_PATHS {
            if entry.disposition == Disposition::WaitTicket {
                assert!(
                    entry.ticket.is_some_and(|t| !t.trim().is_empty()),
                    "{:?} {} 是等票但没票号",
                    entry.method,
                    entry.path
                );
            } else {
                assert!(entry.ticket.is_none(), "{:?} {} 不是等票，不该带票号", entry.method, entry.path);
            }
        }
    }

    #[test]
    fn whitelist_never_contains_a_live_engine_route() {
        for entry in DEAD_PATHS {
            assert!(
                !ENGINE_ROUTES.iter().any(|(m, p)| *m == entry.method && *p == entry.path),
                "白名单里混进了引擎活路由：{} {}（{:?}）",
                entry.method,
                entry.path,
                entry.disposition
            );
        }
    }

    #[test]
    fn every_engine_call_path_is_either_live_or_whitelisted() {
        let mut leaked = Vec::new();
        for &(method, path) in engine_call_paths().iter() {
            let normalized = crate::capability::normalize_path(path);
            if ENGINE_ROUTES.iter().any(|(m, p)| *m == method && *p == normalized) {
                continue;
            }
            if DEAD_PATHS.iter().any(|e| e.method == method && e.path == normalized) {
                continue;
            }
            leaked.push(format!("{method} {path}"));
        }
        assert!(leaked.is_empty(), "协议层出现既不在引擎路由、也不在白名单的路径：{leaked:?}");
    }

    /// Nous 0.1.8：三仓的 `create/files/file/publish` 已落活 —— 活路由表必须有，
    /// 死路径账本里不许再留；触发器工程面（Nous#95）也已落活。
    #[test]
    fn resource_file_endpoints_and_trigger_projects_are_live() {
        let resources: Vec<_> = ["skills", "prompts", "extensions"]
            .into_iter()
            .flat_map(|kind| {
                [
                    ("POST", "create"),
                    ("GET", "files"),
                    ("GET", "file"),
                    ("PUT", "file"),
                    ("POST", "publish"),
                    ("POST", "duplicate"),
                ]
                .into_iter()
                .map(move |(method, op)| (method, format!("v1/{kind}/{op}")))
            })
            .collect();
        for (method, path) in resources {
            assert!(
                ENGINE_ROUTES.iter().any(|(m, p)| *m == method && *p == path),
                "{method} {path} 已落活却没进活路由表"
            );
            assert!(
                !DEAD_PATHS.iter().any(|e| e.method == method && e.path == path),
                "{method} {path} 已落活，不许还挂在死路径账本里"
            );
        }
        let triggers = [
            ("GET", "v1/trigger-projects"),
            ("GET", "v1/trigger-projects/files"),
            ("GET", "v1/trigger-projects/file"),
            ("PUT", "v1/trigger-projects/file"),
            ("POST", "v1/trigger-projects/create"),
            ("POST", "v1/trigger-projects/publish"),
            ("POST", "v1/trigger-projects/archive"),
            ("POST", "v1/trigger-projects/restore"),
            ("POST", "v1/trigger-projects/purge"),
            ("GET", "v1/trigger-projects/categories"),
            ("POST", "v1/trigger-projects/categories"),
            ("POST", "v1/trigger-projects/category"),
            ("GET", "v1/trigger-projects/order"),
            ("PUT", "v1/trigger-projects/order"),
            ("POST", "v1/trigger-projects/sync"),
            // Desk#36：发布历史 + 一键回滚。
            ("GET", "v1/trigger-projects/history"),
            ("POST", "v1/trigger-projects/rollback"),
            // Desk#66：清单校验（草稿进、问题出行号）。
            ("POST", "v1/trigger-projects/validate"),
            // Desk#40：试跑（工作区版、不落盘不提交）。
            ("POST", "v1/trigger-projects/test"),
            // Desk#69：发布前的影响面（名字走路径段，不是 query）。
            ("GET", "v1/trigger-projects/{name}/preflight"),
        ];
        for (method, path) in triggers {
            assert!(
                ENGINE_ROUTES.iter().any(|(m, p)| *m == method && *p == path),
                "{method} {path} 已落活却没进活路由表"
            );
            assert!(
                !DEAD_PATHS.iter().any(|e| e.method == method && e.path == path),
                "{method} {path} 已落活，不许还挂在死路径台账里"
            );
        }
        // Desk#65：流水账本走的是**定义面的老路径**（`/v1/triggers/{code}/fires`），
        // 不是工程面。Nous#114 在同一路径上扩回包，所以它必须是「活」的 ——
        // 还挂在死路径台账里，流水层就会被当成等票端点灰掉。
        let (method, path) = ("GET", "v1/triggers/{code}/fires");
        assert!(
            ENGINE_ROUTES.iter().any(|(m, p)| *m == method && *p == path),
            "{method} {path} 已落活却没进活路由表"
        );
        assert!(
            !DEAD_PATHS.iter().any(|e| e.method == method && e.path == path),
            "{method} {path} 已落活，不许还挂在死路径台账里"
        );
        let removed: Vec<_> = DEAD_PATHS.iter().filter(|e| e.disposition == Disposition::Removed).collect();
        assert_eq!(removed.len(), 8, "删只允许 3 条旧拓扑化石 + 5 条旧面板");
        assert_eq!(removed.iter().filter(|e| e.path.ends_with("/{op}")).count(), 3, "三仓旧拓扑化石应在删里");
        assert!(removed.iter().all(|e| e.path.starts_with("api/") || e.path.ends_with("/{op}")), "删里混进能力型端点");
    }

    /// Desk#14：夹具元数据与 routes 原样回包（不许手写）。
    #[test]
    fn routes_fixture_has_provenance() {
        let raw = include_str!("../../nous-engine/tests/fixtures/routes.json");
        let fixture: serde_json::Value = serde_json::from_str(raw).unwrap();
        let captured = fixture["_captured_at"].as_str().unwrap_or_default();
        let version = fixture["_engine_version"].as_str().unwrap_or_default();
        println!("routes 夹具 _captured_at={captured}");
        println!("routes 夹具 _engine_version={version}");
        println!("routes 夹具 provenance={}", fixture["_provenance"]);
        assert!(!captured.is_empty(), "夹具缺 _captured_at");
        assert!(!version.is_empty(), "夹具缺 _engine_version");
        // 数字改一次就要问一次「为什么」：这条断言是防「夹具被悄悄裁掉一半」的。
        // 2026-12-09：**整份按 0.1.50 build bb04cfac 真产物重抓**（Nous #163 全五票
        // 合入之后），191 → 192，新增 `POST /v1/sessions/:id/context/exclusions`
        // （Nous#167 的 entry 级上下文排除 / 恢复）。此前 18 条手加的欠账早在
        // 2026-12-03 那次整份重抓里结清了。
        assert_eq!(
            fixture["routes"].as_array().unwrap().len(),
            196,
            "0.1.50（build bb04cfac）现抓整份 192 条；两条线各自手加：3 条元素库媒体路由\
             （`media` 清单 + 逐层取图，Nous 素材 v2，192 → 195）与 `POST /v1/repos/:repo/categories`\
             （本仓新落的类别目录动作，→ 196）。内核部署后整份重抓"
        );
        assert!(fixture["_provenance"].get("commit").is_some());
    }

    /// 夹具里的路由模板 + 把 `{repo}` 展开成四个真仓名。
    ///
    /// 引擎侧 `/v1/repos/{repo}/…` 是**一条**路由带路径参数，客户端打的却是
    /// `/v1/repos/extend/archive` 这种具体地址。只按模板字面比，两边永远对不上，
    /// 于是「客户端在用的路径」会被误判成漏账。
    fn fixture_engine_paths() -> std::collections::BTreeSet<String> {
        let raw = include_str!("../../nous-engine/tests/fixtures/routes.json");
        let fixture: serde_json::Value = serde_json::from_str(raw).unwrap();
        let mut engine = std::collections::BTreeSet::new();
        for route in fixture["routes"].as_array().unwrap() {
            let method = route["method"].as_str().unwrap().to_string();
            let path = crate::capability::normalize_path(route["path"].as_str().unwrap());
            engine.insert(format!("{method} {path}"));
            if path.contains("{repo}") {
                for repo in ["presets", "skills", "prompts", "extend"] {
                    engine.insert(format!("{method} {}", path.replace("{repo}", repo)));
                }
            }
            // 客户端清单里也有模板（`/v1/repos/{repo}/categories`）：夹具带 `:repo`，
            // 两边都展开成真仓名后才对得上（只展开一边 = 「明明登记了却说没登记」）。
            if path.contains(":repo") {
                for repo in ["presets", "skills", "prompts", "extend"] {
                    engine.insert(format!("{method} {}", path.replace(":repo", repo)));
                }
            }
        }
        engine
    }

    /// Desk#14 判据：每条客户端活路径（method + path）必须在夹具里。
    #[test]
    fn live_client_paths_are_in_routes_fixture() {
        let engine = fixture_engine_paths();
        let mut leaked = Vec::new();
        for &(method, path) in engine_call_paths().iter() {
            let key = format!("{} {}", method, crate::capability::normalize_path(path));
            let is_dead = DEAD_PATHS.iter().any(|e| {
                e.method == method && e.path == crate::capability::normalize_path(path)
            });
            if !is_dead && !engine.contains(&key) {
                leaked.push(key);
            }
        }
        assert!(leaked.is_empty(), "客户端活路径不在真引擎夹具里：{leaked:?}");
    }

    /// Desk#14 判据：客户端路径表里不在夹具的，必须在死路径账本且处置 != 活。
    #[test]
    fn paths_absent_from_fixture_are_in_dead_paths() {
        let engine = fixture_engine_paths();
        let mut unaccounted = Vec::new();
        for &(method, path) in engine_call_paths().iter() {
            let key = format!("{} {}", method, crate::capability::normalize_path(path));
            if engine.contains(&key) {
                continue;
            }
            // 进账即「处置 != 活」：等票 / 灰 / 删三种都不是「路径在夹具里」。
            if !DEAD_PATHS.iter().any(|e| {
                e.method == method && e.path == crate::capability::normalize_path(path)
            }) {
                unaccounted.push(key);
            }
        }
        assert!(unaccounted.is_empty(), "夹具里没有、又没进死路径账本的路径：{unaccounted:?}");
    }

    /// Desk#14 判据：夹具多出的路径只打警告清单，不失败。
    #[test]
    fn fixture_only_routes_are_reported_as_warnings() {
        let raw = include_str!("../../nous-engine/tests/fixtures/routes.json");
        let fixture: serde_json::Value = serde_json::from_str(raw).unwrap();
        let mut known = std::collections::BTreeSet::new();
        for &(method, path) in engine_call_paths().iter() {
            known.insert(format!(
                "{} {}",
                method,
                crate::capability::normalize_path(path)
            ));
        }
        let mut warnings = Vec::new();
        for route in fixture["routes"].as_array().unwrap() {
            let key = format!(
                "{} {}",
                route["method"].as_str().unwrap(),
                crate::capability::normalize_path(route["path"].as_str().unwrap())
            );
            if !known.contains(&key) {
                warnings.push(key);
            }
        }
        println!("夹具多出、客户端未用的 {} 条（只警告）：", warnings.len());
        for w in &warnings {
            println!("  WARN 引擎有、客户端没用：{w}");
        }
        // 警告清单本身不失败；这里只确认夹具非空。
        assert!(!fixture["routes"].as_array().unwrap().is_empty());
    }

    #[test]
    fn catalog_covers_every_dead_path_family() {
        assert_eq!(
            DEAD_PATHS.len(),
            15,
            "17 条减 Desk#73 落活的转附件 1 条、减 #77 抽走的 fs/dirs 与 sessions/config 两条\
             （都早已落活）；更早还减过触发器工程面 11 条（Nous#95，移进 ENGINE_ROUTES）；\
             Desk-A6（#85）加回 reset 等票 1 条（引擎只有库面）；\
             Desk-A6R1（#93）的 context/exclusions 已随内核 Nous#167 落活，移进 ENGINE_ROUTES"
        );
        // 转附件（Desk#73）已落活：`POST /v1/resources` 与 `GET /v1/resources/:id`
        // 在 `ENGINE_ROUTES` 与夹具里都不许再挂灰账。
        assert_eq!(
            DEAD_PATHS.iter().filter(|e| e.disposition == Disposition::WaitTicket).count(),
            3,
            "剩 presets 2 条等票 + Desk-A6 的 reset 1 条（引擎只有库面，等 Nous#137 的 HTTP 接线）；\
             Desk-A6R1 的 context/exclusions 已落活；\
             Desk#43 probe 是夹具手加的活路由，不进死路径台账"
        );
        assert_eq!(
            DEAD_PATHS.iter().filter(|e| e.disposition == Disposition::Gray).count(),
            4,
            "archive 2 + sessions/{{archive,purge}} 2"
        );
        assert_eq!(
            DEAD_PATHS.iter().filter(|e| e.disposition == Disposition::Removed).count(),
            8,
            "旧拓扑化石 3 + 旧面板 REST 路径 5；能力型端点一律不删"
        );
    }
}


/// Desk#14 判据 A：扫源码字面量，逐条进账（夹具 / DEAD_PATHS / 客户端清单）。
/// 新增一条 `v1/...` 活路径却没进账，这里 FAIL 并打印 文件:行。
#[cfg(test)]
mod source_literal_audit {
    use std::path::{Path, PathBuf};

    /// 从字面量里取出路径部分。只认 `v1/` 开头（允许前导 `/`），丢掉 query；
    /// `:id` 归一成 `{id}`，`format!` 的匿名占位 `{}` 归一成 `{op}`。
    fn path_from_literal(literal: &str) -> Option<String> {
        let trimmed = literal.trim();
        let has_placeholder = trimmed.starts_with("v1/{") || trimmed.starts_with("/v1/{");
        if !trimmed.starts_with("v1/") && !trimmed.starts_with("/v1/") { return None; }
        let path = trimmed.split(['?', '#', ' ', '，', '。']).next().unwrap_or(trimmed);
        // `v1/archive/` 这类前缀判断常量不是一条路径。
        if path.ends_with('/') && !has_placeholder { return None; }
        // format! 的 `{{op}}` 经过 normalize 会变成 `{{op}}` 这种双花括号，
        // 只认归一后保留单花括号的模板；双花括号由源码原文分支展开。
        if path.contains("{{") && !has_placeholder { return None; }
        let normalized = crate::capability::normalize_path(path)
            .split('/')
            .map(|seg| if seg == "{}" { "{op}".to_string() } else { seg.to_string() })
            .collect::<Vec<_>>()
            .join("/");
        Some(normalized)
    }

    /// 模板是否在任一张表里：`{repo}` 这种占位要按段比（`v1/repos/{repo}/categories`
    /// 与 `v1/repos/skills/categories` 是同一件事的两种写法）。
    fn template_is_known(
        template: &str,
        fixture_paths: &[String],
        dead_paths: &[String],
        client_paths: &[String],
    ) -> bool {
        let segs: Vec<&str> = template.split('/').collect();
        fixture_paths
            .iter()
            .chain(dead_paths.iter())
            .chain(client_paths.iter())
            .any(|other| {
                let other: Vec<&str> = other.split('/').collect();
                other.len() == segs.len()
                    && other.iter().zip(segs.iter()).all(|(a, b)| a == b || a.starts_with('{') || b.starts_with('{'))
            })
    }

    /// 极小 Rust 词法器：只负责把注释和字符串分开。字符串里的 `\"` / `\\`
    /// 正确跳过，原始字符串 `r#"..."#` 也认，char 字面量里的引号不误判。
    fn literals(line: &str) -> Vec<(usize, String)> {
        let b = line.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'/' if i + 1 < b.len() && b[i + 1] == b'/' => break,
                b'r' if i + 1 < b.len() && (b[i + 1] == b'"' || b[i + 1] == b'#') => {
                    let mut j = i + 1;
                    let mut hashes = 0;
                    while j < b.len() && b[j] == b'#' { hashes += 1; j += 1; }
                    if j >= b.len() || b[j] != b'"' { i += 1; continue; }
                    let start = j + 1;
                    let mut k = start;
                    while k < b.len() {
                        if b[k] == b'"' {
                            let mut n = 0;
                            while n < hashes && k + 1 + n < b.len() && b[k + 1 + n] == b'#' { n += 1; }
                            if n == hashes {
                                out.push((start, line[start..k].to_string()));
                                k += 1 + hashes;
                                break;
                            }
                        }
                        k += 1;
                    }
                    i = k.max(i + 1);
                }
                b'"' => {
                    let start = i + 1;
                    let mut k = start;
                    while k < b.len() {
                        if b[k] == b'\\' { k += 2; continue; }
                        if b[k] == b'"' { break; }
                        k += 1;
                    }
                    out.push((start, line[start..k.min(b.len())].to_string()));
                    i = (k + 1).min(b.len());
                }
                b'\'' => {
                    let mut k = i + 1;
                    while k < b.len() {
                        if b[k] == b'\\' { k += 2; continue; }
                        if b[k] == b'\'' { k += 1; break; }
                        k += 1;
                    }
                    i = k;
                }
                _ => i += 1,
            }
        }
        out
    }

    fn source_files(root: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(root).expect("源码目录可读") {
            let entry = entry.expect("目录项可读");
            let path = entry.path();
            if path.is_dir() { source_files(&path, out); }
            else if path.extension().and_then(|e| e.to_str()) == Some("rs") { out.push(path); }
        }
    }

    /// #13 判据 1 的等价物哨兵：nousdesk 侧必须**递归**扫 `src/`，
    /// 子目录（如 `src/app/scrollbar.rs`）里的 v1 字面量不能漏账。
    #[test]
    fn source_literal_audit_scans_nousdesk_subdirectories() {
        // 不引用自己的函数名做 split 锚点，免得哨兵命中自己。
        let src = include_str!("dead_paths.rs");
        assert!(
            src.contains("source_files(&manifest.join(\"src\"), &mut files)"),
            "nousdesk 侧没有递归扫 src/ 子目录"
        );
        let skip_needle = ["if path.is_dir()", " { continue; }"].concat();
        assert!(!src.contains(&skip_needle), "nousdesk 侧还在跳过子目录");
    }

    #[test]
    fn every_v1_literal_in_source_is_accounted_for() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        source_files(&manifest.join("../nous-engine/src"), &mut files);
        // #13：nousdesk 侧同样递归扫 src/**（原来是 read_dir 顶层，
        // `src/app/scrollbar.rs` 这类子目录里的字面量会漏账）。
        // 测试模块与账本自身在下面的循环里单独排除。
        source_files(&manifest.join("src"), &mut files);

        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../nous-engine/tests/fixtures/routes.json"
        )).unwrap();
        let fixture_paths: Vec<String> = fixture["routes"].as_array().unwrap().iter()
            .map(|r| crate::capability::normalize_path(r["path"].as_str().unwrap()))
            .collect();
        let client_paths: Vec<String> = super::engine_call_paths()
            .iter()
            .map(|(_, p)| crate::capability::normalize_path(p))
            .collect();
        let dead_paths: Vec<String> = super::DEAD_PATHS.iter()
            .map(|e| crate::capability::normalize_path(e.path))
            .collect();

        let mut scanned = 0usize;
        let mut leaked = Vec::new();
        let self_file = std::fs::canonicalize(manifest.join("src/dead_paths.rs")).unwrap();
        for file in &files {
            // 账本自身躺在 src/ 下，但它是断言用的生成模板，不是调用点。
            if std::fs::canonicalize(file).unwrap() == self_file { continue; }
            let text = std::fs::read_to_string(file).expect("源码可读");
            // `#[cfg(test)] mod tests` 里的断言字符串不是调用点，不进账。
            let mut in_test_mod = false;
            let mut brace_depth = 0usize;
            for (line_no, line) in text.lines().enumerate() {
                if in_test_mod {
                    brace_depth += line.matches('{').count();
                    brace_depth = brace_depth.saturating_sub(line.matches('}').count());
                    if brace_depth == 0 { in_test_mod = false; }
                    continue;
                }
                if line.contains("#[cfg(test)]") {
                    in_test_mod = true;
                    brace_depth = 0;
                    continue;
                }
                for (col, literal) in literals(line) {
                    let Some(path) = path_from_literal(&literal) else { continue };
                    let raw = literal.trim();
                    // format! 的 `{}` 归一后成了 `{op}`，但源码里本来不是路径段；
                    // 展开逻辑按 `literal` 原文判断，不让归一结果污染后续匹配。
                    let anonymous = raw.contains("v1/{}/") || raw.contains("/v1/{}/");
                    scanned += 1;
                    // 生成模板（`{repo}` / `{}`）按已知取值展开：资源仓三种 ×
                    // presets 生命周期动词；任一实际展开没进账就算漏账。
                    let expansions: Vec<String> = if path == "v1/modules/{op}/enabled" {
                        // Nous#95：`format!("v1/modules/{}/enabled", name)` 的 `{}` 在这里
                        // 是**模块名**，夹具 / 客户端清单都按 `{name}` 模板登记。
                        vec![path.replace("{op}", "{name}")]
                    } else if path.contains("{repo}") {
                        // UI 的 `/v1/{repo}/...`：两种叫法都存在，按前缀分开取。
                        // 文件面（`/v1/{repo}/file`）是三种资源仓；私库面
                        // （`/v1/repos/{repo}/…`）是四个**仓名**，扩展在那里叫 `extend`。
                        let template = path.clone();
                        if path.starts_with("v1/repos/{repo}") {
                            ["presets", "skills", "prompts", "extend"].into_iter()
                                .map(move |repo| template.replace("{repo}", repo))
                                .collect()
                        } else {
                            ["skills", "prompts", "extensions"].into_iter()
                                .map(move |kind| template.replace("{repo}", kind))
                                .collect()
                        }
                    } else if path.contains("{}")
                        && !path.strip_prefix(concat!("v1/presets", "/")).is_some_and(|_| true) {
                        // `format!("/v1/{}/publish", kind.repo().key())`：{} 是资源仓。
                        let template = path.clone();
                        ["skills", "prompts", "extensions"].into_iter()
                            .map(move |kind| template.replace("{}", kind))
                            .collect()
                    } else if path.contains("{op}") && anonymous {
                        // `format!("/v1/{}/publish", kind.repo().key())` 已被归一成 `{op}`。
                        let template = path.clone();
                        ["skills", "prompts", "extensions"].into_iter()
                            .map(move |kind| template.replace("{op}", kind))
                            .collect()
                    } else if path.contains("{}") && path.strip_prefix(concat!("v1/presets", "/")).is_some_and(|_| true) {
                        ["archive", "restore", "purge"].into_iter()
                            .map(|op| path.replace("{}", op)).collect()
                    } else {
                        vec![path.clone()]
                    };
                    for expanded in expansions {
                        // `{tail}` 是路径末段的泛化：只有账本里存在**同一个泛化模板**
                        // 才算进过账（不能拿无关路径的前缀兜底，否则哨兵混得过去）。
                        let family = if expanded.ends_with("/{tail}") {
                            Some(expanded.clone())
                        } else {
                            None
                        };
                        // `format!("v1/tasks/{}/signal", id)` 里的 `{}` 归一成 `{op}`，
                        // 而客户端清单登记的是具名模板（`v1/tasks/{id}/signal`）。两边
                        // 都是「一段路径参数」，所以 `{op}` 按**任意**占位符匹配。
                        let anonymous_match = |template: &str| {
                            template.split('/').count() == expanded.split('/').count()
                                && template.split('/').zip(expanded.split('/')).all(|(a, b)| {
                                    a == b
                                        || (b == "{op}" && a.starts_with('{') && a.ends_with('}'))
                                })
                        };
                        let known = fixture_paths.contains(&expanded)
                            || dead_paths.contains(&expanded)
                            || client_paths.iter().any(|p| {
                                p == &expanded
                                    || anonymous_match(p)
                                    || p.strip_prefix(&expanded).is_some_and(|t| t.starts_with('/'))
                            })
                            || family.as_ref().is_some_and(|template| {
                                // `{tail}` 是路径末段的泛化模板：账本里按字面精确匹配。
                                fixture_paths.iter().chain(dead_paths.iter()).chain(client_paths.iter())
                                    .any(|p| p == template)
                            })
                            // `{{op}}` 在 format! 里是字面 `{op}` 模板（资源仓三族）。
                            || expanded.contains("{{op}}") && ["skills", "prompts", "extensions"].iter()
                                .any(|kind| dead_paths.iter().any(|p| p == &format!("v1/{kind}/{{op}}")))
                            // 同一个模板按仓展开：源码里是 `v1/repos/skills/categories`
                            // 这种具体字面量，登记的是模板或另一个仓的展开名。
                            || {
                                // 同一个模板按仓展开：源码里是 `v1/repos/skills/categories`
                                // 这种具体字面量，登记的是模板或另一个仓的展开名。
                                // 按段替换仓名（`v1/repos/<repo>/…` 的仓名是第 3 段）。
                                let segs: Vec<&str> = expanded.split('/').collect();
                                if segs.len() > 3 && segs[0] == "v1" && segs[1] == "repos" {
                                    // 账本/夹具里两种写法都有：模板 `{repo}` 和具体仓名。
                                    let mut template = segs.clone();
                                    template[2] = "{repo}";
                                    let template = template.join("/");
                                    template_is_known(&template, &fixture_paths, &dead_paths, &client_paths)
                                        || ["presets", "skills", "prompts", "extend"].iter().any(|repo| {
                                            let mut alt = segs.clone();
                                            alt[2] = repo;
                                            let alt = alt.join("/");
                                            fixture_paths.contains(&alt)
                                                || dead_paths.contains(&alt)
                                                || client_paths.contains(&alt)
                                        })
                                } else {
                                    false
                                }
                            };
                        if !known {
                            leaked.push(format!("{}:{}:{} {expanded}", file.display(), line_no + 1, col));
                        }
                    }
                }
            }
        }
        assert!(scanned > 70, "扫描器失灵：只找到 {scanned} 条 v1 字面量");
        assert!(leaked.is_empty(), "源码里的 v1 路径没进夹具 / DEAD_PATHS / 客户端清单：\n{}", leaked.join("\n"));
    }
}
