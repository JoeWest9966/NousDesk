//! `scripts/check-desk.sh` 的验收探针：和生产 UI 走同一个 `EngineClient`。
//!
//! 只打真 `nous-app`（faux provider + token + 临时库），不连任何线上引擎。
//! 每条断言打一行 `ASSERT …`，末行 `DONE`。`--negative` 是负向哨兵：
//! 错 token 必须 401，且库里的 entries 条数不许变。
//!
//! 置顶往返（#10）也在这一份里：pin true → `GET /v1/sessions` 里 `pinned=true` 且跳到第一行
//! → 同锚重放 `version` 不涨、顺序不动 → pin false → 回到原位；不存在的会话必须 404。

use std::time::Duration;

use futures_util::StreamExt;
use nous_engine::sse::{Change, Frame, SseEvent};
use nous_engine::resource::{pending_unit_count, Repo};
use nous_engine::types::{CreateSession, Entries};
use nous_engine::{
    ElementKind, EngineClient, EngineError, PinClient, PinError, SignalClient, SignalError,
    SignalResult, StatsClient,
};

/// Desk 认的合同主版本（探针只用来打诊断，判定在 `capability.rs`）。
fn nousdesk_contract_hint() -> u32 {
    2
}

fn assert_line(ok: bool, label: &str, detail: impl std::fmt::Display) {
    println!("ASSERT {} {} | {}", if ok { "OK" } else { "FAIL" }, label, detail);
    if !ok {
        std::process::exit(1);
    }
}

/// `GET /v1/sessions` 的 id 顺序（引擎按 `pins.ids` 排好序，这里只读它）。
async fn session_order(client: &EngineClient) -> Vec<i64> {
    client
        .sessions()
        .await
        .expect("会话列表可读")
        .items
        .iter()
        .map(|s| s.id)
        .collect()
}

/// 内核 #99（`Nous` 仓 `800fd37`）的三件事实，按 Desk 消费它们的方式验一遍：
///
/// 1. **改名**：`capabilities.modules` 的模块名与 `modules/graph` 的节点名（Desk 靠
///    `capability::module_feature()` 对短名；图节点只做分类，不解析名字）。
/// 2. **vendor 重划**：`Settings` / `Template` / `Library` 这一档原样透传。`Pi` 三个
///    （`ai` / `chord` / `durable`）只在图里 —— 它们不声明端点，不进
///    `capabilities.modules`，所以从 `nodeInfo.vendor` 验。
/// 3. **库文档**：`GET /v1/plugins/{name}/readme` 的白名单从 16 个端点模块扩到盘上
///    `plugin.toml` 全集。库（`chord`）必须 200 且有正文；改名后的模块（`Sessions` /
///    `About_Modules`）照新名 200；旧名（`sessions`）与新旧都不存在的名字必须 404
///    `unknown_module` —— 白名单跟着改名走，不是两张表。
async fn plugin_surface_checks(
    client: &EngineClient,
    caps: &nous_engine::Capabilities,
    docs_ready: bool,
) {
    // 1a. 端点模块：内核 #99 改名后的 16 行。`Repo` / `Presets-Admin` / `About_Modules` /
    // `Models` / `env` 是引擎侧模块，Desk 没入口，也一并钉住名字。
    for name in [
        "Sessions",
        "env",
        "Repo",
        "Presets",
        "Presets-Admin",
        "Skill",
        "Data_Archive",
        "Combos",
        "Trigger_Core",
        "Data_DataManager",
        "About_Modules",
        "Device",
        "Prompts",
        "Extend",
        "Models",
        "Element_Core",
    ] {
        assert_line(
            caps.modules.iter().any(|m| m.name == name),
            &format!("kernel99.capabilities.{name}"),
            format!("capabilities.modules 共 {} 行", caps.modules.len()),
        );
    }

    // 1b. 负向哨兵：#99 之前的七个旧名不许再出现在清单里。改名只改一边（引擎改了、
    // Desk 还在等旧名）时这条先红，而不是真机上某颗图标静默灰掉。
    for gone in [
        "sessions",
        "repo",
        "presets",
        "presets-admin",
        "combos",
        "Nous_Prompts",
        "AboutME_ModuleRelationshipNetwork",
    ] {
        assert_line(
            !caps.modules.iter().any(|m| m.name == gone),
            &format!("kernel99.capabilities.old-name-gone.{gone}"),
            format!("引擎还在报旧名 `{gone}`"),
        );
    }

    // 1c. vendor 重划：胶囊只认引擎报的值（`capability::vendor_label` 原样透传）。
    // 票面第 4 点：vendor 胶囊必须出 `Settings` / `Template` / `Library`。
    for (name, vendor) in [
        ("Sessions", "Nous"),
        ("Repo", "Nous"),
        ("Device", "Nous"),
        ("env", "Nous"),
        ("Presets", "Template"),
        ("Presets-Admin", "Template"),
        ("Combos", "Template"),
        ("Prompts", "Library"),
        ("Skill", "Library"),
        ("Extend", "Library"),
        ("About_Modules", "Settings"),
        ("Data_Archive", "Data"),
        ("Data_DataManager", "Data"),
        ("Trigger_Core", "Trigger"),
        ("Models", "Element"),
        ("Element_Core", "Element"),
    ] {
        let got = caps
            .modules
            .iter()
            .find(|m| m.name == name)
            .and_then(|m| m.vendor.as_deref());
        assert_line(
            got == Some(vendor),
            &format!("kernel99.vendor.{name}"),
            format!("期望 {vendor}，引擎报 {got:?}"),
        );
    }
    // 「胶囊不翻译」：Desk 侧只有原样透传 + 「—」两个分支，没有 vendor 白名单。
    let vendors: std::collections::BTreeSet<&str> = caps
        .modules
        .iter()
        .filter_map(|m| m.vendor.as_deref())
        .collect();
    for wanted in ["Settings", "Template", "Library"] {
        assert_line(
            vendors.contains(wanted),
            &format!("kernel99.vendor.capsule.{wanted}"),
            format!("{vendors:?}"),
        );
    }

    // 2. 模块图：节点新名、册页里的 vendor、没有悬空边。
    // 图是 0.1.41 之后才有的端点；没有它就没有关系块（整块不显示，不是空白图）。
    let graph = client.module_graph().await.expect("modules/graph 可读");
    let nodes: std::collections::BTreeSet<&str> =
        graph.nodes.iter().map(String::as_str).collect();
    for node in [
        "About_Modules",
        "Presets",
        "Presets-Admin",
        "Prompts",
        "Sessions",
        "ai",
        "chord",
        "durable",
        "ai-types",
        "env-ssh",
        "Fixture",
        "Routes",
        "Runtime",
        "Server",
        "Store",
        "Telemetry",
        "Tools",
        "Wire",
        "Dispatcher",
        "Extend-Probe",
        "Extend-SDK",
    ] {
        assert_line(
            nodes.contains(node),
            &format!("kernel99.graph.node.{node}"),
            format!("graph.nodes 共 {} 个", nodes.len()),
        );
    }
    let dangling = graph
        .edges
        .iter()
        .filter(|e| !nodes.contains(e.from.as_str()) || !nodes.contains(e.to.as_str()))
        .count();
    assert_line(
        dangling == 0,
        "kernel99.graph.edges.dangling",
        format!("{dangling} 条边的一端不在 nodes 里（{} 节点 / {} 边）", nodes.len(), graph.edges.len()),
    );
    // `Pi` 是出身标签（#97 的 vendor 口径），不是「无端点」：三个库都不进 capabilities，
    // 只能在图的册页里读到，正是 Desk 详情页那一行 vendor 胶囊的原料。
    // #99 之后 `About_Modules` 换到 `Settings` 门下，`Presets` / `Combos` 进 `Template`。
    for (node, vendor) in [
        ("ai", "Pi"),
        ("chord", "Pi"),
        ("durable", "Pi"),
        ("Dispatcher", "Trigger"),
        ("Extend-Probe", "Library"),
        ("Extend-SDK", "Library"),
        ("Store", "Nous"),
        ("About_Modules", "Settings"),
        ("Presets", "Template"),
        ("Combos", "Template"),
        ("Prompts", "Library"),
        ("Skill", "Library"),
    ] {
        let got = graph
            .node_info
            .iter()
            .find(|info| info.name == node)
            .map(|info| info.vendor.as_str());
        assert_line(
            got == Some(vendor),
            &format!("kernel99.graph.vendor.{node}"),
            format!("期望 {vendor}，nodeInfo 报 {got:?}"),
        );
    }

    // 3. 库文档（#97 任务 A + #99 改名）：库名 200 且有正文，改名后的模块名照新名 200，
    // 旧名与陌生名 404。票面判据「点 About_Modules 读文档出正文」就是中间那一条。
    if !docs_ready {
        println!(
            "SKIP kernel99.readme.* | 没有 docs/plugins（NOUS_DOCS_DIR 未设）：库文档断言跳过（不算通过）"
        );
        return;
    }
    for (name, label) in [("chord", "lib.chord"), ("About_Modules", "module.About_Modules")] {
        match client.plugin_readme(name).await {
            Ok(doc) => assert_line(
                doc.module == name && !doc.markdown.trim().is_empty() && doc.bytes > 0,
                &format!("kernel99.readme.{label}"),
                format!("{} 字节，version={}", doc.bytes, doc.version),
            ),
            Err(other) => assert_line(
                false,
                &format!("kernel99.readme.{label}"),
                format!("`{name}` 的文档读不到（docs/plugins 没同步 / 白名单没跟上改名）：{other:?}"),
            ),
        }
    }
    match client.plugin_readme("Sessions").await {
        Ok(doc) => assert_line(
            doc.module == "Sessions" && !doc.markdown.trim().is_empty(),
            "kernel99.readme.module.Sessions",
            format!("{} 字节", doc.bytes),
        ),
        Err(other) => assert_line(
            false,
            "kernel99.readme.module.Sessions",
            format!("端点模块的文档也读不到：{other:?}"),
        ),
    }
    // 旧名解析不到：改名是**一处真相**，引擎不会同时认两个名字（Desk 只在
    // `module_aliases()` 里留历史名，那是客户端侧的事）。
    for gone in ["sessions", "__desk_probe_missing__"] {
        match client.plugin_readme(gone).await {
            Err(EngineError::Engine { status: 404, .. }) => {
                assert_line(
                    true,
                    &format!("kernel99.readme.unknown.404.{gone}"),
                    "404",
                );
            }
            Err(other) => assert_line(
                false,
                &format!("kernel99.readme.unknown.404.{gone}"),
                format!("该 404，实际 {other:?}"),
            ),
            Ok(doc) => assert_line(
                false,
                &format!("kernel99.readme.unknown.404.{gone}"),
                format!("不存在的模块居然有文档：{} 字节", doc.bytes),
            ),
        }
    }
}

/// Desk-A6R1（#93）：上下文条目级排除的**对表**（协议层 + 等票台账）。
///
/// 票面判据「真 `_routes` 与 capabilities 夹具对表，死路径不计通过」在这里落成两条：
///
/// 1. 引擎的两个自报面必须一致 —— `capabilities.agent.features.contextExclusions`
///    声明 `true` ⟺ `/v1/_routes` 里真的挂着 `POST /v1/sessions/:id/context/exclusions`
///    （声明了却没挂 = 按钮亮着点下去 404；挂了却没声明 = 入口永远灰）；
/// 2. 这条端点**当前产物上还不存在**时，Desk 的等票台账（`dead_paths.rs` 的
///    `DeadPath::wait(…, "Nous#167")`）才算诚实。它一上线这条断言就红 —— 提醒把那条
///    从 `DEAD_PATHS` 搬进 `ENGINE_ROUTES`、重抓 `routes.json` 与
///    `fixtures/agent/capabilities-agent.json`（**不改成第四种状态**）。
async fn context_exclusions_checks(client: &EngineClient) {
    /// `_routes` 报的是路由模板（路径参数统一 `:id`），客户端常量也写成同形。
    const WANTED: (&str, &str) = ("POST", "/v1/sessions/:id/context/exclusions");
    let caps = client.capabilities().await.expect("capabilities 可读");
    let declared = caps
        .agent()
        .and_then(|agent| agent.features.context_exclusions);
    let routes = client.routes().await.expect("/v1/_routes 可读");
    let live = routes.routes.iter().any(|route| {
        route.method == WANTED.0
            && route.path.trim_end_matches('/').replace("{id}", ":id") == WANTED.1
    });
    assert_line(
        declared.unwrap_or(false) == live,
        "context.capability.matches-routes",
        format!(
            "contextExclusions={declared:?} / 路由 {WANTED:?}={live}（引擎两个自报面必须一致）"
        ),
    );
    assert_line(
        live,
        "context.dead-path.not-live",
        "内核 Nous#167 已落活：这条端点必须真在 _routes 里（不在 = 等票台账该保持，\
         在 = dead_paths.rs 该把它搬进 ENGINE_ROUTES）",
    );
}

/// `GET /v1/modules/updates`（Nous#94 / Desk#22）：**要么 404，要么自洽**。
///
/// 这里**不判「谁新」**（那是 `nousdesk::version` 的纯函数，`version.rs` 里穷举过）；
/// 只钉两件事：老引擎那条 404 真的长得像「没有这条端点」（客户端据此整块不出现），
/// 新引擎的回包能被客户端的 `UpdateModule` 读懂、且三处口径没有自相矛盾。
async fn updates_checks(client: &EngineClient) {
    match client.module_updates(false).await {
        // 老引擎（0.2.0 之前）：axum 的空 404。**这不是失败**，是「整块不出现」的前提。
        Err(EngineError::Engine { status: 404, .. }) => {
            assert_line(true, "module_updates.old-engine-404", "没有这条端点");
        }
        Err(other) => {
            println!("ASSERT FAIL module_updates.reachable | {other:?}");
            std::process::exit(1);
        }
        Ok(updates) => {
            assert_line(
                true,
                "module_updates.reachable",
                format!("{} 个模块 available={}", updates.modules.len(), updates.available),
            );
            // `available:false` 的界面上要有原因（否则只剩「检查不可用」四个字，用户没法排错）。
            assert_line(
                updates.available || updates.error.is_some(),
                "module_updates.unavailable_has_reason",
                format!("available={} error={:?}", updates.available, updates.error),
            );
            // 「拿到了清单」才谈得上「这个模块不在清单里」：`available:false` 时 `missing` 必须空。
            assert_line(
                updates.available || updates.missing.is_empty(),
                "module_updates.missing_only_with_manifest",
                updates.missing.join(","),
            );
            // 没写自报版本的模块**不许**拿发行版号冒充 `current`：那是把「某个模块落后」
            // 说成「引擎落后」的源头（客户端一见 `currentSource != "module"` 就不比）。
            let impostors: Vec<&str> = updates
                .modules
                .iter()
                .filter(|module| module.current_source.as_deref() != Some("module"))
                .filter(|module| module.current.is_some())
                .map(|module| module.name.as_str())
                .collect();
            assert_line(
                impostors.is_empty(),
                "module_updates.current_matches_source",
                impostors.join(","),
            );
            // 「有清单」= 有拉取时刻：界面那句「检查于 X」全靠它。
            assert_line(
                !updates.available || updates.checked_at.is_some(),
                "module_updates.available_has_checked_at",
                format!("{:?}", updates.checked_at),
            );
        }
    }
}

/// Desk#77 判据 1：config 面板勾技能走的是**相对改法**，回包是**生效值**。
///
/// 引擎（`pi-durable::configure_session`）只认 `{add:[],remove:[]}` 对象；发数组会被
/// `filter(is_object)` **静默跳过** —— 回包原样、界面弹回，就是「点了没用」。
/// 这条判据对着**真引擎**验，比断言请求体形状更硬：发 add 看见它出现，发 remove 看见它消失。
async fn config_skills_checks(client: &EngineClient) {
    // 一条干净的会话（不挂任何技能），别让别的判据建的那条干扰结论。
    let made = client
        .create(&CreateSession {
            name: Some("desk-probe-skills".into()),
            model: Some(serde_json::json!({ "provider": "faux", "modelId": "echo" })),
            template: Some(None),
            ..Default::default()
        })
        .await
        .expect("建会话可读");
    let id = made.id;

    let add = nous_engine::types::RelativeChange {
        add: vec!["probe-skill-one".into()],
        remove: Vec::new(),
    };
    let after_add = client
        .config(
            id,
            &nous_engine::types::ConfigPatch {
                skills: Some(add),
                ..Default::default()
            },
        )
        .await
        .expect("config 可写");
    assert_line(
        after_add.skills.iter().any(|s| s == "probe-skill-one"),
        "config.skills.add",
        format!("回包生效值 = {:?}", after_add.skills),
    );

    let remove = nous_engine::types::RelativeChange {
        add: Vec::new(),
        remove: vec!["probe-skill-one".into()],
    };
    let after_remove = client
        .config(
            id,
            &nous_engine::types::ConfigPatch {
                skills: Some(remove),
                ..Default::default()
            },
        )
        .await
        .expect("config 可写");
    assert_line(
        !after_remove.skills.iter().any(|s| s == "probe-skill-one"),
        "config.skills.remove",
        format!("回包生效值 = {:?}", after_remove.skills),
    );
}

/// Desk#77 判据 3：目录页的读面真的通，且**能逐层进**。
///
/// 灰账把 `GET v1/fs/dirs` 记成「等机器凭证」的时候，整个目录页被一个假理由禁用。
/// 这条判据钉住「起点可读 + 起点底下第一层可读」，与 UI 的进入动作同一个调用序列。
async fn fs_dirs_checks(client: &EngineClient) {
    let top = client.dirs(None, None).await.expect("fs/dirs 起点可读");
    assert_line(
        !top.dirs.is_empty(),
        "fs_dirs.start",
        format!("path={:?} 子目录 {} 个", top.path, top.dirs.len()),
    );
    let first = top.dirs[0].path.clone();
    let inside = client
        .dirs(Some(&first), None)
        .await
        .expect("fs/dirs 进入第一层可读");
    assert_line(
        inside.path.as_deref() == Some(first.as_str()),
        "fs_dirs.enter",
        format!("进入 {first} → path={:?}", inside.path),
    );
}

fn usage() -> ! {
    eprintln!(
        "用法: desk_probe <host> <token> [--negative] [--reset] [--resync] [--tools] [--approval] [--history] [--context] [--multidb] [--chaos-seed] [--chaos-check <会话> <最少条数>] [--elements <私库根>] [--docs]"
    );
    std::process::exit(2);
}

/// Desk#106（多库 Nous#180）：faux 多库场景的**客户端侧**断言（`--multidb` 模式）。
///
/// 场景引擎由 `check-desk.sh` 用 `NOUS_FAUX_SCENARIO=multi-db` 起：场景声明两个库
/// （`default` / `work`），default 的会话是 1、work 的会话是 2（每库自己的号）。
/// 引擎侧的判据（建库即开即用 / kill-9 矩阵 / 清单崩溃安全）在 Nous 仓的
/// `check-desk.sh` 里；这里只钉 **Desk 消费面**：五个客户端的 scoped 路由、别名等价、
/// 隔离负向、SSE 按库订阅。
async fn multidb_scenario_checks(client: &EngineClient) {
    // 能力门：`capabilities.databases` 四门全开（`databases_gate` 的唯一输入）。
    // 没有这一块，Desk 的四门一律 Unknown → 灰 +「引擎版本不支持多库」，别拿 404 猜。
    let caps = client.capabilities().await.expect("capabilities 可读");
    let gates = caps.databases();
    let all_on = gates.as_ref().is_some_and(|d| {
        d.list.enabled && d.create.enabled && d.rename.enabled && d.delete.enabled
    });
    assert_line(all_on, "multidb.capability.gates", format!("{gates:?}"));

    // scoped 路由送到**那个库**：work 的会话是 2（每库自己的号），不是 default 的 1。
    let work = client.with_db("work");
    let work_sessions = work.sessions().await.expect("work 库会话可读");
    let work_ids: Vec<i64> = work_sessions.items.iter().map(|s| s.id).collect();
    assert_line(
        work_ids == vec![2],
        "multidb.scoped.sessions",
        format!("work 的会话 id：{work_ids:?}（要的是 [2]）"),
    );

    // 别名等价：旧 `/v1/sessions`（不带库）与显式 `/v1/databases/default/sessions`
    // 给同一份数据（引擎侧钉的是逐字节等价；客户端消费面钉到会话 id 一层）。
    let legacy_ids: Vec<i64> = client
        .sessions()
        .await
        .expect("旧别名可读")
        .items
        .iter()
        .map(|s| s.id)
        .collect();
    let scoped_default_ids: Vec<i64> = client
        .with_scope(Some("default"))
        .sessions()
        .await
        .expect("scoped default 可读")
        .items
        .iter()
        .map(|s| s.id)
        .collect();
    assert_line(
        legacy_ids == scoped_default_ids,
        "multidb.alias.equal",
        format!("旧别名 {legacy_ids:?} vs scoped default {scoped_default_ids:?}"),
    );

    // 隔离负向：default 的会话 1 在 work 的路由下必须 404（串数据比报错严重得多）。
    let foreign = work.entries(1).await;
    let status = match foreign {
        Err(EngineError::Engine { status, .. }) => status,
        other => {
            assert_line(false, "multidb.isolation.404", format!("拿到了 {other:?}"));
            unreachable!()
        }
    };
    assert_line(
        status == 404,
        "multidb.isolation.404",
        format!("HTTP {status}"),
    );

    // scoped SSE：work 库自己的流，首帧是 snapshot（切库重连的基线从这一帧起）。
    let mut stream = work.events(2).await.expect("work 库 SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    // 首帧是 snapshot，且信封认的是 **work 库的会话 2**（不是 default 的任何会话）。
    assert_line(
        matches!(first.event, SseEvent::Snapshot(_)) && first.envelope.session_id == Some(2),
        "multidb.scoped.sse.snapshot",
        format!(
            "sessionId={:?}（要 Some(2)），事件是 {}",
            first.envelope.session_id,
            if matches!(first.event, SseEvent::Snapshot(_)) { "snapshot" } else { "别的" }
        ),
    );
}

/// 元素库的删除判据：**盘上那份文件必须真的不见了**。
///
/// 锁的是 2026-11-24 真机上那个坑 —— 客户端只拿得到一次快照的 `etag`，盘上被别人改过
/// 就永远 409。协议层的边界只能在这里钉：过期 `base` = 409 且文件**原地不动**；
/// 正确 `base` = 真的删掉 + 一条 `chore(...): rm`。
///
/// 种子在 `scripts/check-desk.sh`（临时 git 私库：`probe-group` / `probe-pack`）。
async fn elements_checks(client: &EngineClient, repo: &str) {
    let group = format!("{repo}/groups/probe-group.json");
    let pack = format!("{repo}/packages/probe-pack.json");

    let list = client.elements().await.expect("元素库可读");
    let Some(item) = list.groups.iter().find(|e| e.id == "probe-group").cloned() else {
        println!("ASSERT FAIL elements.list.seeded | 私库里没有 probe-group（种子没落？）");
        std::process::exit(1);
    };
    assert_line(
        item.etag.is_some(),
        "elements.list.etag",
        item.etag.clone().unwrap_or_default(),
    );

    // 过期 base：409，且文件一个字不许动（否则「防误删别人的新版」就是句空话，
    // 而客户端那边的 409 分支也就永远走不到）。
    let stale = client
        .element_delete(
            ElementKind::Groups,
            "probe-group",
            Some("stale-base-not-on-disk"),
            Some("probe-el-stale"),
        )
        .await;
    let stale_status = match &stale {
        Err(EngineError::Engine { status, .. }) => Some(*status),
        _ => None,
    };
    assert_line(
        stale_status == Some(409),
        "elements.stale-base.409",
        format!("{stale:?}"),
    );
    assert_line(
        std::path::Path::new(&group).exists(),
        "elements.stale-base.kept",
        &group,
    );

    // 正确 base：删掉 + 一条提交（回执里 `commit` 就是提交，没提交就说明没真删）。
    let receipt = client
        .element_delete(
            ElementKind::Groups,
            "probe-group",
            item.etag.as_deref(),
            Some("probe-el-rm"),
        )
        .await
        .expect("带正确 base 的删除要成功");
    assert_line(
        receipt.commit.is_some(),
        "elements.delete.commit",
        format!("{:?}", receipt.commit),
    );
    assert_line(
        !std::path::Path::new(&group).exists(),
        "elements.delete.file-gone",
        &group,
    );

    let after = client.elements().await.expect("元素库可读");
    assert_line(
        after.find(ElementKind::Groups, "probe-group").is_none(),
        "elements.delete.listed-gone",
        format!("剩 {} 组", after.groups.len()),
    );

    // 同一个 requestId 重放：不许产生第二个提交。
    // 内核现在回 404（`remove` 先 `read_file` 再查幂等锚）；哪天改成 `replay:true`
    // 也照样过 —— 这里钉的是「不再写一次」，不是某一句话。
    let replay = client
        .element_delete(
            ElementKind::Groups,
            "probe-group",
            item.etag.as_deref(),
            Some("probe-el-rm"),
        )
        .await;
    let replay_ok = matches!(&replay, Err(EngineError::Engine { status: 404, .. }))
        || matches!(&replay, Ok(r) if r.replay);
    assert_line(
        replay_ok,
        "elements.delete.replay-no-second-write",
        match &replay {
            Ok(r) => format!("replay={} commit={:?}", r.replay, r.commit),
            Err(e) => e.to_string(),
        },
    );
    assert_line(
        !std::path::Path::new(&group).exists(),
        "elements.delete.replay-still-gone",
        &group,
    );

    // 不带 base 的删除（坏元素 `etag:null`、以及别人已经顺手删了的情形）：也要真删掉。
    let receipt = client
        .element_delete(ElementKind::Packages, "probe-pack", None, Some("probe-el-pack"))
        .await
        .expect("不带 base 的删除要成功");
    assert_line(
        receipt.commit.is_some() && !std::path::Path::new(&pack).exists(),
        "elements.delete.nobase",
        &pack,
    );
}

/// Desk-A6（#85）：reset / handoff 场景的引擎侧断言（`--reset` 模式）。
///
/// 场景引擎由 `check-desk.sh` 用 `NOUS_FAUX_SCENARIO=reset-handoff` 起，
/// 会话 id 是 1（见 `crates/nous-engine/tests/fixtures/agent/reset-handoff.json`）。
async fn reset_scenario_checks(client: &EngineClient) {
    let mut stream = client.events(1).await.expect("SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    let SseEvent::Snapshot(snapshot) = &first.event else {
        panic!("reset 场景的首帧不是 snapshot");
    };
    // 判据 6：新上下文起点 = 那条 `pi.reset`（稳定标识 = entry id）。
    let start = snapshot.context.as_ref().and_then(|c| c.start_entry_id);
    assert_line(
        start == Some(12),
        "reset.context.start",
        format!("{start:?}"),
    );
    let boundary = snapshot.context.as_ref().and_then(|c| c.boundary.as_ref());
    assert_line(
        boundary.is_some_and(|b| b.kind.as_deref() == Some("pi.reset")),
        "reset.context.kind",
        format!("{boundary:?}"),
    );
    assert_line(
        boundary.is_some_and(|b| b.head == serde_json::json!(12)),
        "reset.context.head.self",
        "pi.reset 的 head 是自己（不是别的保留 entry）",
    );
    // 判据 2：旧 entry 全在（新的在前：reset 12 在前，旧 user 10 在后）。
    assert_line(
        snapshot
            .entries
            .iter()
            .any(|e| e.id == serde_json::json!(12) && e.kind == "pi.reset"),
        "reset.entry.in.history",
        "新上下文起点 entry 在历史里（不是只在 context 键里）"
    );
    assert_line(
        snapshot
            .entries
            .iter()
            .any(|e| e.id == serde_json::json!(10) && e.kind == "pi.user"),
        "reset.old-entry.kept",
        "旧 entry 全在：模型不再看见，但库里还在（可查看 / fork / 导出）"
    );
    // 判据 4：工具 handoff 落地后**当前 run 可继续** —— live.run 还在场。
    assert_line(
        snapshot.live.as_ref().is_some_and(|live| {
            live.run.as_ref().is_some_and(|run| run.task_id == Some(70))
        }),
        "reset.run.continues",
        "handoff 落地不停 run（不能因 reset entry 出现就停止 streaming）"
    );
    // 判据（#99）：reset 之后历史保留（旧 entry 10 + reset entry 12 都在），
    // 并且会话列表说人话 —— `last.kind` 是 `pi.reset`，不是内部 record `pi.live`。
    let kept = client.entries(1).await.expect("entries 可读");
    let sessions = client.sessions().await.expect("sessions 可读");
    let row = sessions.items.iter().find(|s| s.id == 1).expect("会话 1");
    let kept_ids: Vec<String> = kept.items.iter().map(|e| e.id.to_string()).collect();
    let last_kind = row.last.as_ref().map(|last| last.kind.as_str());
    assert_line(
        kept.items.iter().any(|e| e.id == serde_json::json!(10))
            && kept
                .items
                .iter()
                .any(|e| e.id == serde_json::json!(12) && e.kind == "pi.reset")
            && last_kind == Some("pi.reset")
            // 票面原话是「不是 `pi.live`」：上面那句已经更强（必须是 pi.reset），
            // 这一句留着把**负向**也写明白 —— 会话列表不许拿内部 record 当摘要。
            && last_kind != Some("pi.live"),
        "reset.sessions.last-not-live",
        format!("entries={kept_ids:?}, last={:?}", row.last),
    );
    // 判据（#99）续：历史列表新的在前 —— reset 之后**最上面那条就是 reset 自己**，
    // 不是内部 record（`pi.live` 的 checkpoint 之类不许混到 `entries` 顶上）。
    assert_line(
        kept.items
            .first()
            .is_some_and(|e| e.id == serde_json::json!(12) && e.kind == "pi.reset"),
        "reset.entries.newest-is-reset",
        format!("entries={kept_ids:?}"),
    );
    // 能力门（判据：入口灰不灰按引擎声明）：今天部署引擎 reset = false
    // （只有库面，没有 /v1 入口）—— 入口灰，引擎接线翻 true 才亮。
    let caps = client.capabilities().await.expect("capabilities 可读");
    let declared = caps.agent().and_then(|agent| agent.features.reset);
    assert_line(
        declared == Some(false),
        "reset.capability.declared",
        format!("{declared:?}（入口灰；引擎接线翻 true 才亮，不靠 404 猜）")
    );
}

/// Desk-A10（#89）：历史 / 列表摘要 / 未读水位场景的引擎侧断言（`--history` 模式）。
///
/// 场景引擎由 `check-desk.sh` 用 `NOUS_FAUX_SCENARIO=compaction` 起：上下文边界是
/// `pi.compaction`（摘要 entry id=20，`parent`/`head` = 第一条保留的 entry 10），
/// 压缩后还有一条 `pi.user`（21）。这里钉三件 Desk 侧一致性依赖的引擎事实：
/// 1. `entries[]` 只有七种公开 entry kind（含 `pi.context-edit`；内部 record 不混进来）；
/// 2. compaction entry 带摘要正文 + `head` 边界（不是用户消息 / assistant 回答）；
/// 3. 未读水位由引擎算：`POST /v1/read` 回 0，重复标记不倒退。
async fn history_scenario_checks(client: &EngineClient) {
    // Desk-A6R1（#93）：`pi.context-edit` 是第七种公开 entry（审计记录，不是边界）。
    // 白名单跟着 `wire.md` 的「七种」走 —— 引擎哪天多一种，这里先红。
    const PUBLIC: [&str; 7] = [
        "pi.user",
        "pi.assistant",
        "pi.system",
        "pi.tool-result",
        "pi.reset",
        "pi.compaction",
        "pi.context-edit",
    ];
    let mut stream = client.events(1).await.expect("SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    let SseEvent::Snapshot(snapshot) = &first.event else {
        panic!("compaction 场景的首帧不是 snapshot");
    };
    // 边界（判据 3）：compaction 的上下文起点是**第一条保留的 entry 10**
    // （`boundary.entryId` 才是摘要 entry 20）；reset 的起点才是 reset 自己（A6）。
    let context = snapshot.context.as_ref();
    assert_line(
        context.and_then(|c| c.start_entry_id) == Some(10),
        "history.context.start",
        format!("{:?}", context.and_then(|c| c.start_entry_id)),
    );
    let boundary = context.and_then(|c| c.boundary.as_ref());
    assert_line(
        boundary.is_some_and(|b| b.entry_id == Some(20)),
        "history.context.boundary-entry",
        format!("{boundary:?}"),
    );
    assert_line(
        boundary.is_some_and(|b| b.kind.as_deref() == Some("pi.compaction")),
        "history.context.kind",
        format!("{boundary:?}"),
    );
    assert_line(
        boundary.is_some_and(|b| b.head == serde_json::json!(10)),
        "history.context.head.first-kept",
        format!("{boundary:?}"),
    );
    // 公开 entry 全集（判据 11）：内部 record 不许混进 entries。
    let kinds: Vec<&str> = snapshot.entries.iter().map(|e| e.kind.as_str()).collect();
    assert_line(
        kinds.iter().all(|kind| PUBLIC.contains(kind)),
        "history.entry.kinds.public",
        format!("{kinds:?}"),
    );
    assert_line(
        snapshot
            .entries
            .iter()
            .any(|e| e.id == serde_json::json!(20) && e.kind == "pi.compaction"),
        "history.compaction.entry",
        "摘要 entry 在历史里（不是只在 context 键里）",
    );
    // 摘要正文 + 边界：Desk 的导出 / 目录靠这两样，不自己编。
    let summary = snapshot
        .entries
        .iter()
        .find(|e| e.id == serde_json::json!(20));
    assert_line(
        summary
            .and_then(|e| e.extra.get("text"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| text.contains("<summary>")),
        "history.compaction.summary",
        format!("{summary:?}"),
    );
    assert_line(
        summary
            .and_then(|e| e.extra.get("parent"))
            .is_some_and(|head| *head == serde_json::json!(10)),
        "history.compaction.head",
        "parent/head = 第一条保留的 entry（旧 entry 仍在库里）",
    );
    // GET /v1/entries 同一份形状（新的在前）+ last 摘要按引擎值给。
    let entries = client.entries(1).await.expect("entries 可读");
    let ids: Vec<i64> = entries.items.iter().filter_map(|e| e.id.as_i64()).collect();
    assert_line(
        ids.windows(2).all(|pair| pair[0] > pair[1]),
        "history.entries.desc",
        format!("{ids:?}"),
    );
    let sessions = client.sessions().await.expect("sessions 可读");
    let row = sessions.items.iter().find(|s| s.id == 1).expect("会话 1");
    assert_line(
        row.last
            .as_ref()
            .is_some_and(|last| PUBLIC.contains(&last.kind.as_str())),
        "history.last.public-kind",
        format!("{:?}", row.last),
    );
    // 判据（#99）：重复帧幂等 —— 同一份快照重放（另开一条 SSE 重连）不长第二条
    // 历史、**不重复回答**。Desk 侧按 durable entry id 合并（`history::merge`），
    // 这里钉引擎侧的前提，而且钉的是**整张表**：重放回来与重放后的
    // `GET /v1/entries` 都得是同一份 id 序列（不是「条数碰巧一样」），
    // assistant 条数也不许多出来一条回答。
    let first_ids: Vec<String> = snapshot.entries.iter().map(|e| e.key()).collect();
    let assistants_before = snapshot
        .entries
        .iter()
        .filter(|e| e.kind == "pi.assistant")
        .count();
    let mut replayed = client.events(1).await.expect("重连 SSE 200").boxed_local();
    let second: Frame = tokio::time::timeout(Duration::from_secs(5), replayed.next())
        .await
        .expect("重连首帧及时")
        .expect("重连有首帧")
        .expect("重连首帧可解析");
    let SseEvent::Snapshot(replay) = &second.event else {
        panic!("重连首帧不是 snapshot");
    };
    let replay_ids: Vec<String> = replay.entries.iter().map(|e| e.key()).collect();
    let assistants_replayed = replay
        .entries
        .iter()
        .filter(|e| e.kind == "pi.assistant")
        .count();
    let after_replay = client.entries(1).await.expect("重放后 entries 可读");
    let after_ids: Vec<String> = after_replay
        .items
        .iter()
        .map(|e| e.id.to_string())
        .collect();
    let assistants_after = after_replay
        .items
        .iter()
        .filter(|e| e.kind == "pi.assistant")
        .count();
    let ids_text: Vec<String> = entries.items.iter().map(|e| e.id.to_string()).collect();
    let unique_after: std::collections::HashSet<&String> = after_ids.iter().collect();
    assert_line(
        replay_ids == first_ids
            && after_ids == ids_text
            && unique_after.len() == after_ids.len()
            && assistants_before == assistants_replayed
            && assistants_after == assistants_before,
        "history.frame.replay.idempotent",
        format!(
            "快照 {first_ids:?}（assistant {assistants_before}）→ 重放 {replay_ids:?}\
             （assistant {assistants_replayed}）→ GET {after_ids:?}（assistant {assistants_after}）"
        ),
    );
    // 判据（#99）：导出负向哨兵 —— 内部 state / checkpoint 只在 `tasks` / `documents`
    // 里，不进 `entries`。Desk 的导出只吃 entries（`history::is_internal` 再兜一层），
    // 这里钉「导出源里根本没有它们」，而且**哨兵得真存在**（`tasks` 里确实有
    // checkpoint、`documents` 里确实有 `pi.live`）—— 否则这条负向检查就是空的。
    let task_sentinels: Vec<&serde_json::Value> = snapshot
        .tasks
        .iter()
        .filter_map(|task| task.state.as_ref()?.checkpoint.as_ref())
        .collect();
    let live_document = snapshot.documents.iter().find(|doc| doc.kind == "pi.live");
    // 内部 record 的 kind 单子（`history::is_internal` 那份的线上版）：entries 里
    // 一条都不许出现。上一条 `history.entry.kinds.public` 已经按**白名单**查了快照，
    // 这里再按**黑名单**查 `GET /v1/entries`，两边都错才会漏。
    const INTERNAL: [&str; 8] = [
        "pi.live",
        "pi.memo",
        "pi.signal",
        "pi.usage",
        "pi.ext",
        "pi.inbox",
        "pi.agent",
        "pi.checkpoint",
    ];
    let struct_leak = entries.items.iter().find_map(|entry| {
        // 结构面：内部 kind，或 `extra` 里挂着 checkpoint / state 载荷。
        (INTERNAL.contains(&entry.kind.as_str())
            || entry.extra.contains_key("checkpoint")
            || entry.extra.contains_key("state"))
        .then_some((entry.kind.clone(), entry.extra.clone()))
    });
    // 正文面：把每条 entry 的「导出会读到的字」（正文 + 透传字段）摊成一份，
    // 内部 record 的名字 / checkpoint 都不许出现。
    let exported_source: String = entries
        .items
        .iter()
        .map(|entry| format!("{}{:?}", entry.text.as_deref().unwrap_or(""), entry.extra))
        .collect::<Vec<_>>()
        .join("\n");
    let text_leak = ["checkpoint", "pi.live"]
        .into_iter()
        .find(|needle| exported_source.contains(*needle));
    assert_line(
        !task_sentinels.is_empty()
            && live_document.is_some()
            && struct_leak.is_none()
            && text_leak.is_none(),
        "history.export.no-internal-state",
        format!(
            "tasks.checkpoint={} pi.live={} entries={} 条, struct_leak={struct_leak:?} text_leak={text_leak:?}",
            task_sentinels.len(),
            live_document.is_some(),
            entries.items.len()
        ),
    );
    // 未读水位（判据 7）：引擎算，客户端不数；重复标记不倒退。
    let read = client.mark_read(1).await.expect("mark_read 可读");
    assert_line(
        read.unread == 0,
        "history.unread.read-zero",
        format!("{read:?}"),
    );
    let again = client.mark_read(1).await.expect("重复标已读");
    assert_line(
        again.read_at.is_some() && again.read_at >= read.read_at,
        "history.unread.monotonic",
        format!("{:?} -> {:?}", read.read_at, again.read_at),
    );
    let unread = client.unread().await.expect("unread 可读");
    assert_line(
        unread.count(1) == 0,
        "history.unread.waterline",
        format!("{:?}", unread.of(1)),
    );

    // ── Desk#100：分页（`?limit=&cursor=`）────────────────────────────────
    //
    // faux 场景 seed 不出 1000 条 entry（这条会话一共 3 条：21 / 20 / 10），所以走
    // 「小 limit 多页」的等价证明：一页 2 条 → 2 页（最后一页不满），逐页翻到
    // `next == null`，拼起来必须与「一次性拉全」**同一份列表**。Desk 侧翻正之后
    // `history::merge` 按 id 幂等前插 —— 拼起来等同全量，就是「目录的
    // `entry_index` 不错位」在协议层能拿到的那份证据。1000 条那档由
    // `crates/nousdesk/src/paging.rs` 的单测覆盖（100 条一页 × 7 页）。
    let full: Vec<serde_json::Value> = entries.items.iter().map(|e| e.id.clone()).collect();
    let total = full.len();
    const PAGE: usize = 2;
    let mut pages = 0usize;
    let mut paged: Vec<serde_json::Value> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut first_next: Option<serde_json::Value> = None;
    let mut per_page_desc = true;
    let mut page_lens: Vec<usize> = Vec::new();
    loop {
        let page = client
            .entries_page(1, Some(PAGE), cursor.as_deref())
            .await
            .expect("分页读得到");
        pages += 1;
        if pages > 100 {
            // 游标不推进就会在这儿打转：宁可红，别把探针挂死。
            assert_line(false, "history.page.converges", format!("翻了 {pages} 页"));
        }
        page_lens.push(page.items.len());
        let ids: Vec<serde_json::Value> = page.items.iter().map(|e| e.id.clone()).collect();
        per_page_desc &= ids.windows(2).all(|pair| {
            matches!((pair[0].as_i64(), pair[1].as_i64()), (Some(a), Some(b)) if a > b)
        });
        paged.extend(ids);
        let next = page.next.clone();
        if pages == 1 {
            first_next = next.clone();
        }
        match next.as_ref() {
            // 游标不透明：**原样**回传（客户端不解码，见 `wire.md`）。
            Some(serde_json::Value::String(text)) if !text.is_empty() => {
                cursor = Some(text.clone());
            }
            None => break,
            other => {
                assert_line(false, "history.page.cursor-shape", format!("{other:?}"));
                break;
            }
        }
    }
    assert_line(
        pages == total.div_ceil(PAGE) && pages >= 2,
        "history.page.pages",
        format!("{pages} 页（total={total} limit={PAGE}）"),
    );
    assert_line(
        first_next.is_some(),
        "history.page.first-has-next",
        format!("total={total} limit={PAGE} next={first_next:?}"),
    );
    assert_line(
        per_page_desc,
        "history.page.desc-per-page",
        format!("{pages} 页，每页内新的在前"),
    );
    assert_line(
        paged.len() == total,
        "history.page.count",
        format!("逐页 {} 条 / 一次性 {total} 条", paged.len()),
    );
    let unique: std::collections::HashSet<String> =
        paged.iter().map(|id| id.to_string()).collect();
    assert_line(
        unique.len() == paged.len(),
        "history.page.no-duplicate",
        format!("{} 条不重 / 共 {}", unique.len(), paged.len()),
    );
    // 逐页拼起来 == 一次性拉全：Desk 翻正之后按 id 前插，顺序唯一 ⇒ 目录不错位。
    assert_line(
        paged == full,
        "history.page.concat-equals-full",
        format!("第 1 条 {:?} / 最后 1 条 {:?}", paged.first(), paged.last()),
    );
    let last_len = page_lens.last().copied().unwrap_or(0);
    assert_line(
        last_len < PAGE,
        "history.page.last-short",
        format!("最后一页 {last_len} 条（不满一页 = next == null 才停）"),
    );
    // 最旧那条是**公开** kind：分页不把内部 record 带进来（A10 判据 11 的时间轴）。
    let oldest_kind = entries
        .items
        .last()
        .map(|e| e.kind.clone())
        .unwrap_or_default();
    assert_line(
        PUBLIC.contains(&oldest_kind.as_str()),
        "history.page.oldest-public-kind",
        oldest_kind.clone(),
    );
    // 上限：超 1000 截断**不报错**（客户端不该自己算上限）。
    let capped = client
        .entries_page(1, Some(100_000), None)
        .await
        .expect("limit 超上限不该报错");
    assert_line(
        capped.items.len() == total,
        "history.page.limit-cap",
        format!("limit=100000 → {} 条 / 共 {total}", capped.items.len()),
    );
    // 负向：伪造的游标 / limit=0 是 400 —— 客户端不许当成功（`wire.md`）。
    let forged = client.entries_page(1, None, Some("d-not-a-cursor")).await;
    let forged_status = match &forged {
        Err(EngineError::Engine { status, .. }) => Some(*status),
        _ => None,
    };
    assert_line(
        forged_status == Some(400),
        "history.page.bad-cursor-400",
        format!("{forged:?}"),
    );
    let zero = client.entries_page(1, Some(0), None).await;
    let zero_status = match &zero {
        Err(EngineError::Engine { status, .. }) => Some(*status),
        _ => None,
    };
    assert_line(
        zero_status == Some(400),
        "history.page.zero-limit-400",
        format!("{zero:?}"),
    );
}

/// Desk-A2（#81）：工具时间线场景的引擎侧断言（`--tools` 模式）。
///
/// 场景引擎由 `check-desk.sh` 用 `NOUS_FAUX_SCENARIO=nested` 起，钉「真引擎给的
/// 快照就是 Desk 归账的那份形状」：顶层槽 + 嵌套槽（两级身份）+ 嵌套 summary 的
/// typed 形状 + `pi.tool` 任务的 checkpoint。Desk 侧的归账（幂等 / append-set 分家 /
/// 快照恢复）在 `live.rs` 单测里钉（同一份语义），这里钉「线上真是这个形状」。
async fn tools_scenario_checks(client: &EngineClient) {
    let mut stream = client.events(1).await.expect("SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    let SseEvent::Snapshot(snapshot) = &first.event else {
        panic!("nested 场景的首帧不是 snapshot");
    };
    let live = snapshot.live.as_ref().expect("nested 场景有 live");
    // 顶层槽：身份 callId、running、带输出（60 秒工具 1 秒内可见 running 的那条）。
    let parent = live.tools.iter().find(|tool| tool.call_id == "call-1");
    assert_line(
        parent.is_some_and(|tool| {
            tool.name.as_deref() == Some("script")
                && tool.status.as_deref() == Some("running")
                && tool.output.as_ref().and_then(|o| o.as_str()) == Some("step 1\n")
        }),
        "tools.parent.slot",
        format!("{parent:?}"),
    );
    // 嵌套槽：两级身份（parentCallId 指回父 callId，callId 以父开头）+ summary
    // 的 typed 形状（isError / durationMs）。
    let children: Vec<&nous_engine::sse::NestedTool> = live.nested_of("call-1").collect();
    assert_line(children.len() == 2, "tools.nested.count", format!("{children:?}"));
    assert_line(
        children.iter().all(|c| c.parent_call_id.as_deref() == Some("call-1")),
        "tools.nested.parent",
        "parentCallId 都指回父槽",
    );
    assert_line(
        children.iter().any(|c| {
            c.call_id == "call-1/b"
                && c.summary.as_ref().is_some_and(|s| !s.is_error && s.duration_ms == Some(3))
        }),
        "tools.nested.summary",
        "done 的嵌套槽带 typed summary（isError / durationMs）",
    );
    // `pi.tool` 任务带 intent checkpoint（phase = call）—— Desk 的 park 语义读它。
    assert_line(
        snapshot.tasks.iter().any(|task| {
            task.id == 71
                && task.kind.as_deref() == Some("pi.tool")
                && task.state.as_ref().is_some_and(|state| {
                    state.checkpoint.as_ref().and_then(|c| {
                        c.get("phase").and_then(serde_json::Value::as_str)
                    }) == Some("call")
                })
        }),
        "tools.task.checkpoint",
        "pi.tool 任务带 intent checkpoint",
    );
    // 能力门：嵌套工具的快照面声明为 true（事件面 false —— 嵌套调用不发帧，
    // 时间线从快照归账；这条钉的是「声明与 Desk 归账路径一致」）。
    let caps = client.capabilities().await.expect("capabilities 可读");
    let nested = caps.agent().and_then(|agent| agent.features.nested_tools);
    assert_line(
        nested.as_ref().is_some_and(|n| n.snapshot),
        "tools.capability.snapshot",
        format!(
            "{nested:?}（快照面亮；事件面 false = 嵌套不发帧，时间线从快照归账）"
        ),
    );
}

/// Desk-A3（#82）：审批 / signal 场景的引擎侧断言（`--approval` 模式）。
///
/// 场景引擎由 `check-desk.sh` 用 `NOUS_FAUX_SCENARIO=approval` 起（Nous 的 faux
/// `approval` 场景：`pi.tool` 任务 73 睡在 `app.approval/approve` 上、memo 里已经有
/// 一个值、还有一个过期 key `old`）。这里钉两件事：
///
/// 1. **待办的发现形状**：快照里 `tasks[].state.signals` + `signals[]`（arrived 标志） +
///    `live.tools` + `checkpoint {phase:"call"}` 就是 Desk 归账的全部依据（`crates/nousdesk` 的
///    `approval.rs` 用同一份夹具做单测）；
/// 2. **五个投递结果各出现一次**（`wire.md` 那张表），外加幂等重放与 401 ——「404 当成功」
///    那种事故在这里先红。
async fn approval_scenario_checks(client: &EngineClient, host: &str, token: &str) {
    let mut stream = client.events(1).await.expect("SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    let SseEvent::Snapshot(snapshot) = &first.event else {
        panic!("approval 场景的首帧不是 snapshot");
    };
    let task = snapshot.tasks.iter().find(|task| task.id == 73);
    let waiting = task.map(nous_engine::Task::waiting).unwrap_or_default();
    assert_line(
        task.is_some_and(|task| task.kind.as_deref() == Some("pi.tool"))
            && waiting
                .iter()
                .any(|key| key.signal == "app.approval" && key.key == "approve"),
        "approval.pending.task",
        format!("task={task:?}"),
    );
    assert_line(
        task.and_then(|task| task.state.as_ref())
            .and_then(|state| state.checkpoint.as_ref())
            .and_then(|checkpoint| checkpoint.get("phase"))
            .and_then(serde_json::Value::as_str)
            == Some("call"),
        "approval.pending.checkpoint",
        "`pi.tool` + checkpoint phase=call = 工具门的重跑现场",
    );
    assert_line(
        task.and_then(|task| task.state.as_ref())
            .and_then(|state| state.until)
            .is_some(),
        "approval.pending.deadline",
        "任务 state.until = 引擎的 deadline（客户端只格式化，不改状态）",
    );
    // `signals[]` 里同一个 key 有两条：还等着的 + 值已到没消费的。**有一条 arrived 就是到了**。
    let keys: Vec<&nous_engine::Signal> = snapshot
        .signals
        .iter()
        .filter(|signal| signal.signal == "app.approval" && signal.key == "approve")
        .collect();
    assert_line(
        keys.len() == 2 && keys.iter().any(|signal| signal.arrived),
        "approval.pending.signals",
        format!("{}", keys.len()),
    );
    // 过期值不进快照（`signals[]` 里没有 key=old），只在 memo 里躺着。
    assert_line(
        !snapshot.signals.iter().any(|signal| signal.key == "old"),
        "approval.pending.expired-absent",
        "过期 key 不进 signals[]",
    );
    let slot = snapshot
        .live
        .as_ref()
        .and_then(|live| live.tools.iter().find(|tool| tool.call_id == "call-approve"));
    assert_line(
        slot.is_some_and(|tool| {
            tool.task_id == Some(73) && tool.status.as_deref() == Some("sleeping")
        }),
        "approval.pending.slot",
        format!("{slot:?}"),
    );
    // 能力声明：signals 投得进，approvals 还是 false —— Desk 据此按**只读**渲染
    // （`SignalPolicy::from_caps`），不凭空画「批准」按钮。
    let caps = client.capabilities().await.expect("capabilities 可读");
    let agent = caps.agent().expect("agent 块在");
    assert_line(
        agent.features.signals == Some(true),
        "approval.capability.signals",
        format!("{:?}", agent.features.signals),
    );
    assert_line(
        agent.features.approvals == Some(false),
        "approval.capability.approvals",
        format!(
            "{:?}（引擎还没接线；Desk 因此只读，不伪造按钮）",
            agent.features.approvals
        ),
    );

    // `SignalClient` 和生产 UI 走同一份实现（token 注入同一处）。
    let signals = SignalClient::with_token(host, Duration::from_secs(10), Some(token))
        .expect("客户端建得起来");

    // ── 五个结果各一次 ──
    // ① duplicate：这个 key 的 memo 里已经有同一版本的值（人已经答过）。
    let duplicate = signals
        .deliver("73", "app.approval", "approve", serde_json::json!({ "allow": true }), Some(1), None)
        .await
        .expect("duplicate 是 2xx");
    assert_line(
        duplicate.outcome() == Some(SignalResult::Duplicate),
        "approval.signal.duplicate",
        format!("{duplicate:?}"),
    );
    // ② invalid：空 key（400，不是「你没答上来」）。
    match signals
        .deliver("73", "app.approval", "", serde_json::json!({ "allow": true }), Some(1), None)
        .await
    {
        Err(SignalError::Engine { status, result, .. }) => assert_line(
            status == 400 && result.as_deref() == Some("invalid"),
            "approval.signal.invalid",
            format!("HTTP {status} result={result:?}"),
        ),
        other => assert_line(false, "approval.signal.invalid", format!("{other:?}")),
    }
    // ③ closed：过期的 key（deadline 先到）—— 迟到回答不生效。
    match signals
        .deliver("73", "app.approval", "old", serde_json::json!({ "allow": true }), Some(1), None)
        .await
    {
        Err(SignalError::Engine { status, result, .. }) => assert_line(
            status == 409 && result.as_deref() == Some("closed"),
            "approval.signal.closed",
            format!("HTTP {status} result={result:?}"),
        ),
        other => assert_line(false, "approval.signal.closed", format!("{other:?}")),
    }
    // ④ not_found：没这条任务（404 不许当成功）。
    match signals
        .deliver("999999", "app.approval", "approve", serde_json::json!({ "allow": true }), Some(1), None)
        .await
    {
        Err(SignalError::Engine { status, result, .. }) => assert_line(
            status == 404 && result.as_deref() == Some("not_found"),
            "approval.signal.not_found",
            format!("HTTP {status} result={result:?}"),
        ),
        other => assert_line(false, "approval.signal.not_found", format!("{other:?}")),
    }
    // ⑤ delivered：一个还没人答过的 key（值落进 memo；同 key 重投就是 duplicate）。
    let delivered = signals
        .deliver("73", "app.approval", "probe-fresh", serde_json::json!({ "allow": true }), Some(1), None)
        .await
        .expect("delivered 是 2xx");
    assert_line(
        delivered.outcome() == Some(SignalResult::Delivered),
        "approval.signal.delivered",
        format!("{delivered:?}"),
    );
    let replay = signals
        .deliver("73", "app.approval", "probe-fresh", serde_json::json!({ "allow": true }), Some(1), None)
        .await
        .expect("重放也是 2xx");
    assert_line(
        replay.outcome() == Some(SignalResult::Duplicate),
        "approval.signal.replay.duplicate",
        "同 (signal, key, version) 重放 = 幂等命中（不产生第二个决定）",
    );
    // 负向哨兵：错 token 投不进（401），端点不是敞开的。
    let bad = SignalClient::with_token(host, Duration::from_secs(10), Some("wrong-token"))
        .expect("客户端建得起来");
    match bad
        .deliver("73", "app.approval", "probe-fresh-2", serde_json::json!({ "allow": true }), Some(1), None)
        .await
    {
        Err(SignalError::Engine { status, .. }) => {
            assert_line(status == 401, "approval.signal.wrong-token-401", format!("HTTP {status}"))
        }
        other => assert_line(false, "approval.signal.wrong-token-401", format!("{other:?}")),
    }
}

/// Desk-A11（#90）：重同步场景的引擎侧断言（`--resync` 模式）。
///
/// 场景引擎由 `check-desk.sh` 用 `NOUS_FAUX_SCENARIO=slow-stream` 起（40 token/s 的
/// 长回答）。现场与判据：
/// - 人为漏帧（读半截停读）＝ 慢消费者的客户端侧等价物；
/// - 重连必须拿到**新的 snapshot**（替换基线，不继续拼旧增量）；
/// - 字接得上：最终文本以停读前的前缀开头，不从零重来、不把前缀拼两遍
///   （「最终 == expected」的全文断言没放进来：实测停读几秒后引擎会把这一轮
///   截停 —— 引擎侧对「持续不排空的订阅者」的行为，不是 Desk 侧能定的语义；
///   Desk 侧「最终等于 snapshot」由 `live.rs` 的单测钉住）；
/// - `seq` 只要求「重连后的切点不比旧的更旧」，不要求连续（跳号不是丢帧）。
async fn resync_scenario_checks(client: &EngineClient) {
    // 慢流脚本发的是这句（`runtime.rs` 的 slow-stream 分支）—— expected 从场景
    // 源码抄过来，独立于被测代码的真值。
    let expected = "slow stream 场景：一长串字，按 40 token/s 吐出来。".repeat(20);

    let _ = client
        .send_message(1, "slow stream 探针", "desk-probe-resync", None, None)
        .await
        .expect("发消息 202");

    // ── 第一条连接：读半截就**故意停读**（慢消费者，人为漏掉后半的帧）──
    // 40 token/s × 740 字 ≈ 18s：读 3 秒（拿到一段前缀）然后停读 3 秒 ——
    // 服务端缓冲替我们存着后面的帧（没有观众也不反压提交路径），这一轮继续跑。
    // 真正的 Lagged 关流需要缓冲顶满（256 帧）—— 合帧后的整条 message 帧太稀，
    // 这个场景顶不满，如实记：Desk 侧的「关流即信号」由单测 + 下面的重连断言覆盖。
    let mut stream = client.events(1).await.expect("SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    assert_line(first.is_snapshot(), "resync.first.snapshot", first.event.type_name());
    assert_line(first.seq().is_some(), "resync.first.seq", format!("{:?}", first.seq()));
    let first_seq = first.seq();
    drop(first);

    let mut prefix = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let frame: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("SSE 帧及时")
            .expect("SSE 有帧")
            .expect("帧可解析");
        if let SseEvent::MessageUpdate { changes, .. } = &frame.event {
            for change in changes {
                match change {
                    Change::TextDelta { delta, .. } => prefix.push_str(delta),
                    Change::Message { message } => {
                        if let Some(text) = message.as_ref().and_then(message_text) {
                            prefix = text;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    assert_line(
        !prefix.is_empty(),
        "resync.prefix-nonempty",
        format!("停读前拼到 {} 字", prefix.chars().count()),
    );
    // 停读 3 秒：后面的帧在服务端缓冲里，这一轮继续跑（慢消费者的客户端侧等价物）。
    tokio::time::sleep(Duration::from_secs(3)).await;

    // ── 第二条连接：重连首帧必须是**新的 snapshot**（替换基线），字接得上 ──
    let mut stream = client.events(1).await.expect("SSE 重连 200").boxed_local();
    let again: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 重连首帧及时")
        .expect("SSE 重连有首帧")
        .expect("重连首帧可解析");
    assert_line(
        again.is_snapshot(),
        "resync.reconnect.snapshot",
        "重连首帧是 snapshot（替换基线），不是继续拼旧增量",
    );
    if let (Some(a), Some(b)) = (again.seq(), first_seq) {
        assert_line(
            a >= b,
            "resync.seq-non-decreasing",
            format!("重连切点 {a} 不比旧的 {b} 更旧"),
        );
    }
    // 重连续上的现场：快照带着半截正文（base），后续 delta 接在它后面。
    let base = match &again.event {
        SseEvent::Snapshot(snapshot) => snapshot
            .generation
            .as_ref()
            .and_then(|generation| generation.message.as_ref())
            .and_then(message_text)
            .unwrap_or_default(),
        _ => String::new(),
    };

    let mut tail = String::new();
    let mut ended = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while tokio::time::Instant::now() < deadline {
        let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("SSE 帧及时");
        let Some(frame) = frame else { break };
        let frame: Frame = frame.expect("帧可解析");
        match frame.event {
            SseEvent::MessageUpdate { changes, .. } => {
                for change in changes {
                    match change {
                        // 增量：接在现有正文后面。
                        Change::TextDelta { delta, .. } => tail.push_str(&delta),
                        // 整条替换：以它为准（Desk reducer 同语义）。
                        Change::Message { message } => {
                            if let Some(text) = message.as_ref().and_then(message_text) {
                                tail = text;
                            }
                        }
                        _ => {}
                    }
                }
            }
            SseEvent::MessageEnd { .. } => {
                ended = true;
                break;
            }
            _ => {}
        }
    }
    assert_line(ended, "resync.message-end-arrived", "重连的流要收到收尾");
    // 字接得上：最终文本以停读前的前缀开头（重连续上，不从零重来、不把前缀
    // 拼两遍）。拼接会在这里变长，重复会在这里变长。
    let full = format!("{base}{tail}");
    assert_line(
        full.starts_with(&prefix),
        "resync.final-extends-prefix",
        format!("最终 {} 字，前缀 {} 字", full.chars().count(), prefix.chars().count())
    );
    let _ = expected;
}

/// Desk-A12（#91）：chaos 验收的**引擎侧存活判据**。
///
/// 票面第 1/4 条要的是「kill -9 之后重开，snapshot / 历史 / 工具 / inbox 一致」。
/// 这里只钉**能机器判的那一半**：
///
/// - `--chaos-seed`：建一条会话 + 两句话（真准入、真提交），把 id 打到 stdout
///   （`SEEDED session=<id> entries=<n>`），给 `check-desk.sh` 记下来；
/// - `--chaos-check <session>`：重开之后读同一条会话，断言会话还在、`entries`
///   条数只增不减（不回退成空）、公开 entry 的 kind 仍在那七种里、且
///   `GET /v1/sessions` 的 `last` 不变成 `pi.live`。
///
/// **不判**：「kill 那一瞬间正在跑的那一轮是否续跑」—— 那要引擎侧的任务矩阵
/// （Nous 仓 `fixspec_e2e` / `g160_worker_kill` 已在测），Desk 这边没有独立真相，
/// 记成待验，不写成绿。
async fn chaos_seed(client: &EngineClient) {
    let created = client
        .create(&CreateSession { name: Some("desk-chaos".into()), ..Default::default() })
        .await
        .expect("建会话 201");
    let id = created.id;
    for (n, text) in ["chaos 第一句", "chaos 第二句"].iter().enumerate() {
        client
            .send_message(id, text, &format!("desk-chaos-{n}"), None, None)
            .await
            .expect("发消息 202");
    }
    // 等准入落盘（placed → 至少一条 user entry 在历史里）。
    let mut entries = 0usize;
    for _ in 0..200 {
        entries = client
            .entries(id)
            .await
            .map(|page| page.items.len())
            .unwrap_or(0);
        if entries >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("SEEDED session={id} entries={entries}");
}

async fn chaos_check(client: &EngineClient, session: i64, expected_min: usize) {
    const PUBLIC: [&str; 7] = [
        "pi.user",
        "pi.assistant",
        "pi.system",
        "pi.tool-result",
        "pi.reset",
        "pi.compaction",
        "pi.context-edit",
    ];
    let page = client.entries(session).await.expect("重开后 entries 仍可读");
    assert_line(
        page.items.len() >= expected_min,
        "chaos.entries-survived",
        format!("kill 前 {expected_min} 条 → 重开 {} 条（只增不减）", page.items.len()),
    );
    let kinds: Vec<&str> = page.items.iter().map(|e| e.kind.as_str()).collect();
    assert_line(
        kinds.iter().all(|kind| PUBLIC.contains(kind)),
        "chaos.entries-public-kinds",
        format!("{kinds:?}"),
    );
    let sessions = client.sessions().await.expect("重开后 sessions 仍可读");
    let row = sessions
        .items
        .iter()
        .find(|s| s.id == session)
        .expect("会话在重开后还在");
    assert_line(
        row.last.as_ref().is_none_or(|last| last.kind != "pi.live"),
        "chaos.last-not-live",
        format!("{:?}", row.last),
    );
    // 重开之后的 SSE 首帧仍是 snapshot（断线重连的权威恢复面还在）。
    let mut stream = client.events(session).await.expect("重开后 SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("重开后 SSE 首帧及时")
        .expect("重开后 SSE 有首帧")
        .expect("首帧可解析");
    assert_line(
        first.is_snapshot(),
        "chaos.reconnect.snapshot",
        first.event.type_name(),
    );
    let SseEvent::Snapshot(snapshot) = &first.event else {
        unreachable!()
    };
    let ids: Vec<String> = snapshot.entries.iter().map(|e| e.key()).collect();
    let unique: std::collections::HashSet<&String> = ids.iter().collect();
    assert_line(
        unique.len() == ids.len(),
        "chaos.snapshot-no-duplicate",
        format!("快照 {} 条 entry，去重后 {} 条", ids.len(), unique.len()),
    );
}

/// assistant message 的正文（`content` 里 text 块的拼接）。
fn message_text(message: &serde_json::Value) -> Option<String> {
    let content = message.get("content")?.as_array()?;
    Some(
        content
            .iter()
            .filter_map(|block| block.get("text").and_then(|t| t.as_str()))
            .collect::<String>()
            .to_string(),
    )
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let mut args = std::env::args().skip(1);
    let host = args.next().unwrap_or_else(|| usage());
    let token = args.next().unwrap_or_else(|| usage());
    let mut negative = false;
    // Desk-A6（#85）：`--reset` 打的是另一个引擎实例（check-desk.sh 用
    // NOUS_FAUX_SCENARIO=reset-handoff 起的），验 reset / handoff 场景的引擎侧形状。
    let mut reset_mode = false;
    // 私库根：给了就把「删除要真从盘上消失」也钉上（要读盘，所以得知道在哪）。
    let mut elements_repo: Option<String> = None;
    // `--docs`：服务端起了 `NOUS_DOCS_DIR`（产物里的 `docs/plugins`）。
    // 没给就跳过库文档那三条 —— 本地 `cargo build` 的产物不带文档，
    // 那不是「适配没做」，但也不能当通过（SKIP 不是绿）。
    let mut docs_ready = false;
    // Desk-A11（#90）：`--resync` 打的是另一个引擎实例（check-desk.sh 用
    // NOUS_FAUX_SCENARIO=slow-stream 起的），验「人为漏帧 → 重连拿新 snapshot
    // → 字接得上、不拼接不重复」。
    let mut resync_mode = false;
    // Desk-A2（#81）：`--tools` 打的是另一个引擎实例（check-desk.sh 用
    // NOUS_FAUX_SCENARIO=nested 起的），验工具时间线的引擎侧形状。
    let mut tools_mode = false;
    // Desk-A3（#82）：`--approval` 打的是另一个引擎实例（check-desk.sh 用
    // NOUS_FAUX_SCENARIO=approval 起的），验待办形状与 signal 的五个结果。
    let mut approval_mode = false;
    // Desk-A10（#89）：`--history` 打的是另一个引擎实例（check-desk.sh 用
    // NOUS_FAUX_SCENARIO=compaction 起的），验历史 / 边界 / 摘要 / 未读水位。
    let mut history_mode = false;
    // Desk-A6R1（#93）：`--context` 只跑上下文排除那两条对表（声明 / 路由 / 等票台账）。
    // 单独成一个模式是为了能对着**任何版本**的引擎单跑：两条断言与版本无关。
    let mut context_mode = false;
    // Desk#106（多库）：`--multidb` 打的是另一个引擎实例（check-desk.sh 用
    // NOUS_FAUX_SCENARIO=multi-db 起的），验五个客户端的 scoped 路由 / 别名等价 /
    // 隔离负向 / scoped SSE。
    let mut multidb_mode = false;
    // Desk-A12（#91）：chaos 的两半 —— 种一条会话 / kill -9 之后核同一份状态。
    let mut chaos_seed_mode = false;
    let mut chaos_check_args: Option<(i64, usize)> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--negative" => negative = true,
            "--reset" => reset_mode = true,
            "--resync" => resync_mode = true,
            "--tools" => tools_mode = true,
            "--approval" => approval_mode = true,
            "--history" => history_mode = true,
            "--context" => context_mode = true,
            "--multidb" => multidb_mode = true,
            "--chaos-seed" => chaos_seed_mode = true,
            "--chaos-check" => {
                let session: i64 = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage());
                let min: usize = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage());
                chaos_check_args = Some((session, min));
            }
            "--elements" => elements_repo = args.next(),
            "--docs" => docs_ready = true,
            _ => usage(),
        }
    }

    let good = EngineClient::with_token(&host, Duration::from_secs(10), Some(&token))
        .expect("客户端建得起来");

    if negative {
        // 负向哨兵：先记下好 token 看到的会话与 entries 数量，错 token 一律 401，
        // 再看好 token 读到的数量没变 —— 错 token 不许产生任何副作用。
        let before = good.sessions().await.expect("好 token 可读").items.len();
        let bad = EngineClient::with_token(&host, Duration::from_secs(10), Some("wrong-token"))
            .expect("客户端建得起来");
        let status = match bad.capabilities().await {
            Err(EngineError::Engine { status, .. }) => status,
            other => {
                println!("ASSERT FAIL wrong-token-401 | 拿到了 {other:?}");
                std::process::exit(1);
            }
        };
        assert_line(status == 401, "wrong-token-401", format!("HTTP {status}"));
        // 连 SSE 也走同一个 token 注入（sse builder），错 token 必须被 401 挡住。
        let sse_status = match bad.events(1).await {
            Err(EngineError::Engine { status, .. }) => status,
            Ok(_) => {
                println!("ASSERT FAIL wrong-token-sse-401 | 错 token 竟然连上了 SSE");
                std::process::exit(1);
            }
            Err(other) => {
                println!("ASSERT FAIL wrong-token-sse-401 | 拿到了 {other:?}");
                std::process::exit(1);
            }
        };
        assert_line(sse_status == 401, "wrong-token-sse-401", sse_status);
        let after_list = good.sessions().await.expect("好 token 仍可读");
        let after = after_list.items.len();
        assert_line(
            after == before,
            "sessions-unchanged",
            format!("{before} -> {after}"),
        );
        // 票面要的是「会话条数 + entries 条数都不变」两样。只比会话条数会漏掉
        // 「某个写路径被错 token 触发了」这种副作用：会话数没变，但多了几条 entry。
        if let Some(id) = after_list.items.first().map(|s| s.id) {
            let guards_before = good.entries(id).await.expect("好 token 可读 entries").items.len();
            // 用错 token 再打一次 entries（401），然后再读一遍数。
            let _ = bad.entries(id).await;
            let guards_after = good.entries(id).await.expect("好 token 仍可读 entries").items.len();
            assert_line(
                guards_after == guards_before,
                "entries-unchanged",
                format!("会话 {id}: {guards_before} -> {guards_after}"),
            );
        } else {
            // 没有会话就没有 entries 可数 —— 明说跳过，不假装验过。
            println!("SKIP entries-unchanged | 引擎上一条会话都没有，没有 entries 可数");
        }
        println!("DONE");
        return;
    }

    // ── Desk-A6（#85）：reset / handoff 场景（独立的引擎实例，`--reset`） ──
    // 现场（faux 场景 reset-handoff）：context 起点落在 `pi.reset`（id 12，带
    // handoff 正文），旧 entry（id 10）仍在历史里，run 继续（taskId 70）——
    // 判据 2 / 4 / 6 的引擎侧真相。Desk 侧的归账在 session_state 的夹具单测里
    // （同一份夹具文件），这里钉「真引擎给的就是这个形状」。
    if reset_mode {
        reset_scenario_checks(&good).await;
        println!("DONE");
        return;
    }

    // ── Desk-A11（#90）：重同步场景（独立的引擎实例，`--resync`） ──
    if resync_mode {
        resync_scenario_checks(&good).await;
        println!("DONE");
        return;
    }

    // ── Desk-A2（#81）：工具时间线场景（独立的引擎实例，`--tools`） ──
    if tools_mode {
        tools_scenario_checks(&good).await;
        println!("DONE");
        return;
    }

    // ── Desk-A3（#82）：审批 / signal 场景（独立的引擎实例，`--approval`） ──
    if approval_mode {
        approval_scenario_checks(&good, &host, &token).await;
        println!("DONE");
        return;
    }

    // ── Desk-A10（#89）：历史 / 边界 / 摘要 / 未读水位（`--history`） ──
    if history_mode {
        history_scenario_checks(&good).await;
        println!("DONE");
        return;
    }

    // ── Desk-A6R1（#93）：上下文排除的声明 / 路由 / 等票台账对表（`--context`） ──
    if context_mode {
        context_exclusions_checks(&good).await;
        println!("DONE");
        return;
    }

    // ── Desk#106（多库）：faux 多库场景的客户端侧断言（`--multidb`） ──
    if multidb_mode {
        multidb_scenario_checks(&good).await;
        println!("DONE");
        return;
    }

    // ── Desk-A12（#91）：chaos 的两半（`--chaos-seed` / `--chaos-check`） ──
    if chaos_seed_mode {
        chaos_seed(&good).await;
        println!("DONE");
        return;
    }
    if let Some((session, min)) = chaos_check_args {
        chaos_check(&good, session, min).await;
        println!("DONE");
        return;
    }

    // ── capabilities：功能面的唯一真相 ───────────────────────────────
    let caps = good.capabilities().await.expect("capabilities 可读");
    // 内核 #99 起这两个模块首字母大写；Desk 的 `module_feature()` 归一后两边都认，
    // 探针这里用引擎真名（清单里报什么就找什么）。
    let sessions = caps.modules.iter().find(|m| m.name == "Sessions");
    let presets = caps.modules.iter().find(|m| m.name == "Presets");
    assert_line(
        sessions.is_some_and(|m| m.enabled),
        "capabilities.sessions.enabled",
        format!("{sessions:?}"),
    );
    // 判据是「能力来自 capabilities，不猜」：presets 说 enabled，就必须真能打通
    // `GET /v1/presets`；说没做，就必须给 reason。原来 `enabled || reason.is_some()`
    // 让 enabled 单独也能过，哨兵把端点删掉照样绿 —— 这里改成真断言。
    let presets_enabled = presets.is_some_and(|m| m.enabled);
    let presets_reason = presets.and_then(|m| m.reason.as_ref());
    assert_line(
        if presets_enabled {
            presets_reason.is_none()
        } else {
            presets_reason.is_some()
        },
        "capabilities.presets.consistent",
        format!("{presets:?}"),
    );
    // Desk#11 判据 4：新引擎必须报 presets.enabled=true（12 条端点已落地）。
    assert_line(
        presets_enabled,
        "presets.enabled",
        format!("{presets:?}"),
    );
    // Nous#95 / Desk#25：这条端点在新内核上有、老内核上是空 404。
    // 探针只判「可辨认的老引擎」与「回执自洽」，不做真启停（那会改 faux 引擎的路由表，
    // 后面的断言就不可信了）——真开关的验法见 `验证.md`。
    match good
        .set_module_enabled("__desk_probe_missing__", false, "desk-probe-module-enabled")
        .await
    {
        Err(EngineError::Engine { status: 404, .. }) => {
            assert_line(true, "module_enabled.404-shape", "未知模块 404（老引擎也是 404）");
        }
        Err(other) => {
            println!("ASSERT FAIL module_enabled.404-shape | {other:?}");
            std::process::exit(1);
        }
        Ok(receipt) => {
            // 真内核上假模块不该成功；真成功就只能验回执形状。
            assert_line(
                receipt.name == "__desk_probe_missing__",
                "module_enabled.receipt-shape",
                format!("{receipt:?}"),
            );
        }
    }
    if presets_enabled {
        let presets_endpoint = reqwest::Client::new()
            .get(format!("{host}/v1/presets"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("presets 探针可达");
        assert_line(
            presets_endpoint.status() == 200,
            "capabilities.presets.enabled.endpoint_200",
            format!("HTTP {}", presets_endpoint.status()),
        );
    } else {
        // 停用时客户端入口灰着，不能因为「碰巧有路由」就说它可用。
        let presets_endpoint = reqwest::Client::new()
            .get(format!("{host}/v1/presets"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("presets 探针可达");
        assert_line(
            presets_endpoint.status() == 404,
            "capabilities.presets.disabled.endpoint_404",
            format!("HTTP {}", presets_endpoint.status()),
        );
    }
    // Desk#11 判据 4：roster 非空（`check-desk.sh` 预置 `Session-Template/probe/preset.json`）。
    let roster = reqwest::Client::new()
        .get(format!("{host}/v1/presets/Session-Template"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("roster 探针可达");
    let roster_status = roster.status();
    let roster_json: serde_json::Value = roster.json().await.unwrap_or(serde_json::Value::Null);
    // 字段名 2026-11-23 从 `items` 改成了 `presets`（跟 `Presets` 类型上的
    // `alias = "items"` 一个口径）。这里两边都认 —— 只认 `items` 的话，
    // 这条断言从改名那天起就一直是红的（不是端点坏了）。
    let items = roster_json
        .get("presets")
        .or_else(|| roster_json.get("items"))
        .and_then(|i| i.as_array());
    assert_line(
        roster_status == 200,
        "presets.roster.200",
        format!("HTTP {roster_status}"),
    );
    assert_line(
        items.is_some_and(|i| !i.is_empty()),
        "presets.roster.items.nonempty",
        format!("{roster_json}"),
    );

    // ── #72：类别挪层级 = `rename {name: 老路径, to: 新父路径/叶子}` ────────────────
    //
    // 种子（`check-desk.sh`）：词表里有 `写作` / `写作/周报` / `研究`，另有一条
    // `probe-cat` 挂着 `写作/周报`。拖「写作/周报」到「研究」上 = 把整枝变成它的
    // 子类别，叶子不变。四件东西都要真的变：词表按前缀改、父在子前、每条预设的
    // `category` 跟着改、重放同锚不落第二份。
    let move_from = "写作/周报";
    let move_to = "研究/周报";
    let move_rid = "desk-probe-cat-move";
    let vocab_before = good
        .preset_categories("Session-Template")
        .await
        .expect("类别名册可读");
    assert_line(
        vocab_before.categories.iter().any(|c| c == move_from),
        "catmove.baseline",
        format!("{:?}", vocab_before.categories),
    );
    let moved = good
        .preset_categories_op(
            "Session-Template",
            "rename",
            move_from,
            Some(move_to),
            move_rid,
        )
        .await
        .expect("挪层级 200");
    assert_line(
        moved.categories.iter().any(|c| c == move_to)
            && !moved.categories.iter().any(|c| c == move_from),
        "catmove.vocab.rewritten",
        format!("{:?}", moved.categories),
    );
    // 整枝跟着走：挪 `写作/周报` 之后，`研究/周报/周末`（后代类别）和挂在上面的预设
    // 都得跟着搬 —— 引擎的 `rename` 按前缀改写。种子里确实有这一层（`check-desk.sh`），
    // 所以这条能真的变红。
    assert_line(
        moved.categories.iter().any(|c| c == "研究/周报/周末")
            && !moved.categories.iter().any(|c| c.starts_with(&format!("{move_from}/"))),
        "catmove.vocab.subtree_followed",
        format!("{:?}", moved.categories),
    );
    let move_parent = move_to.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
    let parent_before_child = matches!(
        (
            moved.categories.iter().position(|c| c == move_parent),
            moved.categories.iter().position(|c| c == move_to),
        ),
        (Some(parent), Some(child)) if parent < child,
    );
    assert_line(
        parent_before_child,
        "catmove.parent_first",
        format!("{:?}", moved.categories),
    );
    let mounted_after = good
        .presets("Session-Template")
        .await
        .expect("名册可读")
        .presets
        .iter()
        .find(|p| p.name == "probe-cat")
        .map(|p| p.category.clone());
    assert_line(
        mounted_after.as_deref() == Some([move_to.to_string()].as_slice()),
        "catmove.preset.category",
        format!("{mounted_after:?}"),
    );
    // 后代挂载也跟着改：`写作/周报/周末` → `研究/周报/周末`。
    let deep_after = good
        .presets("Session-Template")
        .await
        .expect("名册可读")
        .presets
        .iter()
        .find(|p| p.name == "probe-deep")
        .map(|p| p.category.clone());
    assert_line(
        deep_after.as_deref() == Some(["研究/周报/周末".to_string()].as_slice()),
        "catmove.preset.subtree_category",
        format!("{deep_after:?}"),
    );
    // 两条预设挂了这条路径（含后代那条），所以 `touched` 得是 2 —— 不是「>= 1」。
    assert_line(
        moved.touched.as_u64() == Some(2),
        "catmove.touched",
        format!("touched={}", moved.touched),
    );
    // 重放同锚。这条端点的回包**没有 `version` / receipt**（引擎侧 `mutate_categories`
    // 没接幂等锚，`坑.md` 记了），所以可验的证据只有结果层，两条都要：
    // 词表**整份全等**（不是「没多条重复」）+ `touched == 0`（第二遍一条预设都没改写）。
    let replay = good
        .preset_categories_op(
            "Session-Template",
            "rename",
            move_from,
            Some(move_to),
            move_rid,
        )
        .await
        .expect("重放 200");
    assert_line(
        replay.categories == moved.categories,
        "catmove.replay.vocab_stable",
        format!("{:?} -> {:?}", moved.categories, replay.categories),
    );
    assert_line(
        replay.touched.as_u64() == Some(0),
        "catmove.replay.no_second_write",
        format!("touched={}（重放又改了一遍预设，说明不是幂等）", replay.touched),
    );
    let mounted_replay = good
        .presets("Session-Template")
        .await
        .expect("名册可读")
        .presets
        .iter()
        .find(|p| p.name == "probe-cat")
        .map(|p| p.category.clone());
    assert_line(
        mounted_replay == mounted_after,
        "catmove.replay.preset_unchanged",
        format!("{mounted_after:?} -> {mounted_replay:?}"),
    );

    // 元素库（rail 第四个图标）：2026-11-27 引擎模块全名 `elements` → `Element_Core`。
    // Desk 的门只有一道 —— 清单里**有一个 enabled 模块声明 `GET /v1/elements`**。
    // 名字对不上时桌面端只会静默灰掉那颗图标（点了没反应、连 tooltip 都没有），
    // 协议层却到处 200。所以把「谁声明的」打出来，并钉住 enabled。
    let elements_modules: Vec<_> = caps
        .modules
        .iter()
        .filter(|m| m.endpoints.iter().any(|e| e == "GET /v1/elements"))
        .collect();
    assert_line(
        elements_modules.len() == 1 && elements_modules[0].enabled,
        "capabilities.elements.enabled",
        elements_modules
            .iter()
            .map(|m| format!("{} enabled={}", m.name, m.enabled))
            .collect::<Vec<_>>()
            .join(","),
    );

    assert_line(
        caps.runtime.provider.kind == "faux",
        "capabilities.provider.faux",
        &caps.runtime.provider.kind,
    );

    plugin_surface_checks(&good, &caps, docs_ready).await;

    // ── 建会话 → 列表里至少一条 ────────────────────────────────────
    let before = good.sessions().await.expect("会话列表可读").items.len();
    let made = good
        .create(&CreateSession {
            name: Some("desk-probe".into()),
            model: Some(serde_json::json!({
                "provider": "faux",
                "modelId": "echo",
            })),
            template: Some(None),
            ..Default::default()
        })
        .await
        .expect("建会话 201");
    let id = made.id;
    let list = good.sessions().await.expect("会话列表可读").items;
    assert_line(
        list.len() > before,
        "sessions-created",
        format!("{before} -> {}", list.len()),
    );

    // ── 置顶往返：POST /v1/sessions/:id/pin + GET /v1/sessions 的 pinned/排序 ──
    //
    // 判据来自 #10：写进去 → 列表里 `pinned=true` **且排到最前**；同锚重放不落第二条提交；
    // 取消 → 回到原位。**读的是引擎回的清单**，不是客户端的乐观更新 —— 所以
    // 「set_pin 假装成功」这种假实现会在这里变红。
    //
    // 先造第二条会话：只有一条时「排第一」是白送的，顺序断言等于没验。
    let other = good
        .create(&CreateSession {
            name: Some("desk-probe-pin-shift".into()),
            model: Some(serde_json::json!({
                "provider": "faux",
                "modelId": "echo",
            })),
            template: Some(None),
            ..Default::default()
        })
        .await
        .expect("建第二条会话 201")
        .id;
    let pins = PinClient::with_token(&host, Duration::from_secs(10), Some(&token))
        .expect("置顶客户端建得起来");
    let order_before = session_order(&good).await;
    assert_line(
        order_before == vec![other, id],
        "pin.baseline.order",
        format!("新的在前：{order_before:?}（要 [{other}, {id}]）"),
    );

    let request_id_on = format!("desk-probe-pin-{id}-on");
    let receipt = pins
        .set_pin(id, true, &request_id_on)
        .await
        .expect("置顶 200");
    assert_line(
        receipt.changed && receipt.pinned,
        "pin.changed",
        format!("changed={} pinned={}", receipt.changed, receipt.pinned),
    );
    let pinned_list = good.sessions().await.expect("会话列表可读").items;
    assert_line(
        pinned_list.first().map(|s| s.id) == Some(id),
        "pin.jumps_to_top",
        format!(
            "第一行是 {:?}，该是 {id}（原来第一行是 {other}）",
            pinned_list.first().map(|s| s.id)
        ),
    );
    assert_line(
        pinned_list
            .iter()
            .find(|s| s.id == id)
            .is_some_and(|s| s.pinned),
        "pin.pinned_true",
        format!("{id} pinned"),
    );
    let order_pinned: Vec<i64> = pinned_list.iter().map(|s| s.id).collect();
    assert_line(
        order_pinned == vec![id, other],
        "pin.pinned.order",
        format!("{order_pinned:?}（要 [{id}, {other}]）"),
    );

    // 幂等：同一个 requestId 重放 → 不落第二条提交、version 不涨、顺序不动。
    //
    // 注意 `changed`：内核的合同是「重放回**第一次的回执**」，所以重放拿到的还是
    // `changed=true`（那一次确实改了）。可验的幂等证据是 `version` 不涨 + 顺序不动；
    // 票面写的「重放 → changed:false」和内核对不上（`坑.md` 99）。
    let replay = pins
        .set_pin(id, true, &request_id_on)
        .await
        .expect("重放 200");
    assert_line(
        replay.request_id == request_id_on,
        "pin.replay.same_receipt",
        format!("requestId={}", replay.request_id),
    );
    assert_line(
        replay.version == receipt.version,
        "pin.replay.version_stable",
        format!(
            "{} -> {}（涨了就是落了第二条提交）",
            receipt.version, replay.version
        ),
    );
    let order_after_replay = session_order(&good).await;
    assert_line(
        order_after_replay == order_pinned,
        "pin.replay.order_stable",
        format!("{order_pinned:?} -> {order_after_replay:?}"),
    );

    // 取消置顶 → 回到原顺序、pinned=false。
    let request_id_off = format!("desk-probe-pin-{id}-off");
    let receipt = pins
        .set_pin(id, false, &request_id_off)
        .await
        .expect("取消置顶 200");
    assert_line(
        receipt.changed && !receipt.pinned,
        "pin.unpin.changed",
        format!("changed={} pinned={}", receipt.changed, receipt.pinned),
    );
    let unpinned = good.sessions().await.expect("会话列表可读").items;
    let order_after: Vec<i64> = unpinned.iter().map(|s| s.id).collect();
    assert_line(
        order_after == order_before,
        "pin.unpinned_restored",
        format!("{order_before:?} -> {order_after:?}"),
    );
    assert_line(
        unpinned
            .iter()
            .find(|s| s.id == id)
            .is_some_and(|s| !s.pinned),
        "pin.unpinned_false",
        format!("{id} not pinned"),
    );

    // ── #12 判据 4：stats 可用性 + archive 契约（#67 之后：200 + gens 数组） ──
    let stats = StatsClient::with_token(&host, Duration::from_secs(10), Some(&token))
        .expect("stats 客户端建得起来（必须带 token）");
    let usage_raw = stats.usage_raw("day").await.expect("GET /v1/stats/usage 200");
    let totals_ok = nous_engine::console::usage_totals_present(&usage_raw);
    assert_line(
        totals_ok,
        "stats.usage.200.totals",
        format!(
            "totals key={} totalTokens={}",
            usage_raw.get("totals").is_some(),
            usage_raw.get("totals").and_then(|t| t.get("totalTokens"))
                .and_then(|v| v.as_number()).map(|n| n.to_string()).unwrap_or_else(|| "缺失或非数字".into())
        ),
    );
    // archive 现在真有了（Nous#67）：走客户端而不是裸 HTTP ——
    // 裸 HTTP 成功只说明「路由在」，客户端成功才说明「token 注入那条路没漏」。
    match good.archive_list().await {
        Ok(gens) => assert_line(
            true,
            "archive.200.gens",
            format!("gens={} items={}", gens.gens.len(), gens.gens.iter().map(|g| g.items.len()).sum::<usize>()),
        ),
        Err(e) => assert_line(false, "archive.200.gens", format!("{e}")),
    }

    // 负向哨兵：不存在的会话必须 404。静默降级（吞掉错误）会让这条变红。
    match pins
        .set_pin(999_999_999, true, "desk-probe-pin-missing")
        .await
    {
        Err(PinError::Engine { status, .. }) => {
            assert_line(status == 404, "pin.missing.404", format!("HTTP {status}"))
        }
        Ok(receipt) => {
            println!("ASSERT FAIL pin.missing.404 | 不存在的会话竟然成功：{receipt:?}");
            std::process::exit(1);
        }
        Err(other) => {
            println!("ASSERT FAIL pin.missing.404 | 拿到了 {other:?}");
            std::process::exit(1);
        }
    }

    // ── SSE：先订阅、等 snapshot，再发消息 ──────────────────────────
    let mut stream = good.events(id).await.expect("SSE 200").boxed_local();
    let first: Frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("SSE 首帧及时")
        .expect("SSE 有首帧")
        .expect("首帧可解析");
    assert_line(first.is_snapshot(), "sse.snapshot", first.event.type_name());
    // #79 / #156：首帧的信封（`sessionId` + `seq`）是快照的**切点**。没有它就没法跟
    // 后续帧对账 —— 「快照到 N、另一个 GET 读到 N+10」那种事会安静地发生。
    assert_line(
        first.session_id() == Some(id),
        "sse.snapshot.envelope.session",
        format!("{:?}", first.session_id()),
    );
    assert_line(
        first.seq().is_some(),
        "sse.snapshot.envelope.seq",
        format!("{:?}", first.seq()),
    );
    // #79：完整基线的九件。老引擎少几件不算错（加法键），但**声明了就得真给**。
    if let SseEvent::Snapshot(snapshot) = &first.event {
        assert_line(
            snapshot.session.is_some(),
            "sse.snapshot.session",
            snapshot.session.is_some(),
        );
        // `session` 之外的部分**只按引擎声明去验**（`tasks` 为空到底是「没有活任务」还是
        // 「引擎不给」这里分不出来 —— 空表不是证据）。判据在 `sse.rs` 的夹具测试里。
        match caps.agent() {
            Some(agent) => {
                if agent.snapshot_cut_is_seq() {
                    assert_line(
                        first.seq().is_some(),
                        "sse.snapshot.cut.seq",
                        format!("{:?}", first.seq()),
                    );
                } else {
                    println!("SKIP sse.snapshot.cut.seq | 引擎没声明 agent.snapshot.cut == seq");
                }
                if agent
                    .snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.has("live"))
                {
                    // `live` 是**可选**的：会话没有 `pi.live` 文档时引擎给 `null`（空会话
                    // 就是这种）。所以判据是「有没有 `live` 必须跟有没有 `pi.live` 文档一致」，
                    // 不是「声明了就必须有」—— 后者在空会话上会误报。
                    let has_live_doc = snapshot
                        .documents
                        .iter()
                        .any(|document| document.kind == "pi.live");
                    assert_line(
                        snapshot.live.is_some() == has_live_doc,
                        "sse.snapshot.live",
                        format!("live={} pi.live 文档={has_live_doc}", snapshot.live.is_some()),
                    );
                } else {
                    println!("SKIP sse.snapshot.live | 引擎没声明 agent.snapshot.fields 里有 live");
                }
            }
            // 老引擎（没有 `agent` 块）：两条 SKIP，并且**明说**是引擎缺声明 ——
            // 不是适配没做。`check-desk.sh` 会因此红，那是要的：本仓的合同是 2。
            None => {
                println!(
                    "SKIP sse.snapshot.cut.seq | 引擎没有 capabilities.agent（engine {}，Desk 认 contract {}）",
                    caps.server.version,
                    nousdesk_contract_hint()
                );
                println!("SKIP sse.snapshot.live | 同上");
            }
        }
    }

    let submission = good
        .send_message(id, "ping", "desk-probe-1", None, None)
        .await
        .expect("发消息 202");
    assert_line(
        submission.status == "accepted" || !submission.status.is_empty(),
        "message-202",
        &submission.status,
    );

    let (mut starts, mut appended, mut ends) = (0usize, 0usize, 0usize);
    let mut done_reason = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && (starts == 0 || appended == 0 || ends == 0) {
        let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("SSE 帧及时");
        let Some(frame) = frame else { break };
        let frame: Frame = frame.expect("SSE 帧可解析");
        // #79：后续帧也带信封。会话 id 必须与订阅的那条一致（串会话 = 最坏的一种错）。
        if let Some(session) = frame.session_id() {
            assert_line(
                session == id,
                "sse.frame.session",
                format!("{session} == {id}"),
            );
        }
        match frame.event {
            SseEvent::MessageStart { .. } => starts += 1,
            SseEvent::EntryAppended { entry } => {
                appended += 1;
                println!(
                    "FRAME entry_appended reason={:?}",
                    entry.as_ref().and_then(|e| e.extra.get("reason"))
                );
            }
            SseEvent::MessageEnd { entry, .. } => {
                ends += 1;
                done_reason = entry
                    .as_ref()
                    .and_then(|e| e.extra.get("reason"))
                    .and_then(|v| v.as_str())
                    == Some("done");
                println!(
                    "FRAME message_end reason={:?}",
                    entry.as_ref().and_then(|e| e.extra.get("reason"))
                );
            }
            _ => {}
        }
    }
    assert_line(starts > 0, "sse.message_start", starts);
    assert_line(appended > 0, "sse.entry_appended", appended);
    assert_line(ends > 0, "sse.message_end", ends);

    // ── Desk-A5（#84）：停止契约 —— 停止是请求，回执不是终态证据 ──────
    // faux 的生成是瞬时的：abort 落在收尾窗口，两种回执形状都可能（200 幂等
    // 回放 / 409 无活可停）。钉的是「不是 5xx」+「轮子收敛（durable 终态）」：
    // submission 收敛成 unanswered（abort 归因）或正常答完，entry 历史里
    // 用户消息在、assistant 终态 entry 的 reason 是 done / user_cancel。
    let stop_id = good
        .create(&CreateSession {
            name: Some("desk-probe-stop".into()),
            model: Some(serde_json::json!({
                "provider": "faux",
                "modelId": "echo",
            })),
            template: Some(None),
            ..Default::default()
        })
        .await
        .expect("建停止探针会话 201")
        .id;
    let _stop_submission = good
        .send_message(stop_id, "stop me", "desk-probe-stop", None, None)
        .await
        .expect("停止会话发消息 202");
    let stop_status = match good.abort(stop_id).await {
        Ok(_) => 200,
        Err(EngineError::Engine { status, .. }) => status,
        Err(other) => {
            println!("ASSERT FAIL stop.receipt | 停止回执不是 200/409：{other:?}");
            std::process::exit(1);
        }
    };
    assert_line(
        stop_status == 200 || stop_status == 409,
        "stop.receipt",
        format!("HTTP {stop_status}（200 = 送达，409 = 那一刻没活 —— 都不是失败）"),
    );

    // durable 终态证据：轮子收敛 —— submission 变 unanswered（abort 归因）
    // 或从活跃清单里消失（答完了）。SSE 快照轮询，最多 10 秒。
    let mut settled = false;
    let mut reason = "未收敛".to_string();
    let stop_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut stop_stream = good.events(stop_id).await.expect("SSE 200").boxed_local();
    while tokio::time::Instant::now() < stop_deadline && !settled {
        let frame = tokio::time::timeout(Duration::from_secs(5), stop_stream.next())
            .await
            .expect("SSE 帧及时");
        let Some(frame) = frame else { break };
        let frame: Frame = frame.expect("SSE 帧可解析");
        match frame.event {
            SseEvent::Snapshot(snapshot) => {
                let Some(sub) = snapshot
                    .submissions
                    .iter()
                    .find(|s| s.request_id.as_deref() == Some("desk-probe-stop"))
                else {
                    // 活跃清单里没有了 = 答完了（answered 不进快照）。
                    settled = true;
                    reason = "answered".into();
                    continue;
                };
                reason = sub.status.clone().unwrap_or_default();
                settled =
                    !matches!(sub.status.as_deref(), Some("queued") | Some("placed"));
            }
            SseEvent::Submission { record, .. } if record.as_ref().is_some_and(|r| {
                r.status.as_deref() == Some("unanswered")
            }) => {
                settled = true;
                reason = "unanswered".into();
            }
            _ => {}
        }
    }
    assert_line(settled, "stop.settled", format!("submission 收敛：{reason}"));

    // 历史：用户消息在（停止不清聊天）；assistant 终态 entry 的 reason
    // ∈ {done, user_cancel}（瞬时答完 / durable abort 归因）。
    let stop_entries = good.entries(stop_id).await.expect("停止会话历史可读");
    assert_line(
        stop_entries
            .items
            .iter()
            .any(|e| e.kind == "pi.user"),
        "stop.user-entry-kept",
        "停止不清聊天：用户消息保留",
    );
    let terminal_reason = stop_entries
        .items
        .iter()
        .rev()
        .find(|e| e.kind == "pi.assistant")
        .and_then(|e| {
            e.extra
                .get("reason")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });
    assert_line(
        terminal_reason.as_deref() == Some("done")
            || terminal_reason.as_deref() == Some("user_cancel")
            || terminal_reason.is_none(),
        "stop.terminal-reason",
        format!(
            "{terminal_reason:?}（done = 瞬时答完；user_cancel = durable abort 归因；\
             none = 竞态形状 —— abort 早于首个输出，本来就没有终态 entry）"
        ),
    );

    // ── 历史里必须有一条 reason=done 的 assistant entry ─────────────
    let mut found = false;
    let mut last = Vec::new();
    for _ in 0..40 {
        let entries: Entries = good.entries(id).await.expect("历史可读");
        last = entries
            .items
            .iter()
            .filter(|e| e.kind == "pi.assistant")
            .map(|e| format!("{:?}", e.extra))
            .collect();
        // 服务端 `render_entries_page` 当前不投影 `reason` 字段；终态 reason
        // 由 `message_end` 那一帧给出（同一条 assistant entry）。这里两边都验：
        // 历史里确实落了 assistant entry，且同一轮的终态 reason == done。
        if done_reason
            && entries.items.iter().any(|e| {
                e.kind == "pi.assistant" && e.text.as_deref().is_some_and(|t| !t.is_empty())
            })
        {
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_line(found, "entries.assistant.done", format!("{id} {last:?}"));

    // ── 扩展页的三份数据 ───────────────────────────────────────────
    //
    // 资源页要恢复 TS 时代那一套（五档 / 类别树 / 归档 / 变体），靠的是这三份读面。
    // 少一份不是「显示不全」而是**静默变空档**：页面看起来正常，只是那一行永远没有。
    // 引擎那边的种子在 `scripts/check-desk.sh`（临时 NOUS_EXTEND：一条原生 + 一条
    // TS 时代 JS 清单），所以这里能钉住 `kind` 的真实取值。
    let exts = good.extensions().await.expect("扩展清单可读");
    assert_line(
        exts.items.iter().any(|item| item.kind == "native"),
        "ext.items.kind.native",
        format!("{} 条", exts.items.len()),
    );
    assert_line(
        exts.items.iter().any(|item| item.kind == "legacy-js"),
        "ext.items.kind.legacy_js",
        exts.items
            .iter()
            .filter(|item| item.kind == "legacy-js")
            .map(|item| item.name.clone())
            .collect::<Vec<_>>()
            .join(","),
    );
    // `core` 只有种子里真有核心扩展时才为真；探针的临时源码根里没有，所以这里只报数，
    // 不做断言（`core` 的判据在内核 `nous-ext` 的单测里，不靠这一条兜底）。
    println!(
        "INFO ext.items.core_count | {}",
        exts.items.iter().filter(|item| item.core).count()
    );

    let cats = good.ext_categories().await.expect("类别词表可读");
    assert_line(true, "ext.categories.200", cats.categories.len());

    let archive = good.ext_archive().await.expect("归档区可读");
    assert_line(true, "ext.archive.200", format!("{} 条", archive.items.len()));

    let variants = good.ext_variants().await.expect("变体绑定表可读");
    assert_line(
        true,
        "ext.variants.200",
        variants.family("extend").count(),
    );

    // ── Desk-A9 判据 7：扩展只读探针 ────────────────────────────────
    //
    // 种子里的 native-one 没有 artifacts/（探针临时源码根），所以探针**必然**停在
    // spawn —— 这正是要钉的两件事：**失败原文照登**（detail 是引擎原话）与
    // **失败即停**（invoke / teardown 不出现）。全绿（引擎哪天把 spawn 修好）
    // 不算红：那时 handshake 步在不在只报 INFO —— 通道本身（步骤名透传）
    // 由 `ProbeStep.step` 的 String 保证，Desk 不翻译它。
    let probe = good.probe("native-one").await;
    match &probe {
        Ok(out) => {
            assert_line(
                !out.steps.is_empty(),
                "ext.probe.reachable",
                format!("{} 步", out.steps.len()),
            );
            let fail_idx = out.steps.iter().position(|s| !s.ok);
            match fail_idx {
                Some(idx) => {
                    assert_line(
                        out.steps.len() == idx + 1,
                "ext.probe.failure_stops_early",
                        format!("第 {} 步失败后共 {} 步（invoke / teardown 不该出现）", idx + 1, out.steps.len()),
                    );
                    assert_line(
                        !out.steps[idx].detail.is_empty(),
                        "ext.probe.failure_detail_verbatim",
                        format!("第 {} 步：{}", idx + 1, out.steps[idx].detail.chars().take(120).collect::<String>()),
                    );
                }
                None => println!(
                    "INFO ext.probe.all_green | {} 步全绿（handshake 出现：{}）",
                    out.steps.len(),
                    out.steps.iter().any(|s| s.step == "handshake"),
                ),
            }
        }
        // 非 2xx（如 legacy-js 的「TS 时代装不了」）也算「失败原文可见」——
        // 探针端点活着，只是这条扩展过不了第一关。
        Err(e) => assert_line(
            !e.to_string().is_empty(),
            "ext.probe.reachable",
            e.to_string().chars().take(120).collect::<String>(),
        ),
    }

    // ── 底部仓片：#23 的三条判据 ──────────────────────────────────────
    //
    // `scripts/check-desk.sh` 把 `$WORK/extend` 做成一个 git 仓：分支 `feat/probe`
    // （非 main）、没有 remote、脏，且有 2 处内容改动 + 2 个仓级文件（artifacts /
    // deleted-extensions.json）—— 后两个不许算进「处」。
    let st = good.repo_status("extend").await.expect("extend status 可读");
    assert_line(
        st.branch.as_deref() == Some("feat/probe"),
        "repo.status.branch.non_main",
        format!("branch={:?}", st.branch),
    );
    assert_line(
        st.remote.is_none(),
        "repo.status.no_remote",
        format!("remote={:?}", st.remote),
    );
    assert_line(st.dirty, "repo.status.dirty", st.dirty);
    let pen = good.repo_pending("extend").await.expect("extend pending 可读");
    let count = pending_unit_count(Repo::Extensions, &pen.units);
    assert_line(
        count == 2,
        "repo.pending.extend_count",
        format!("{count} 处（raw {} 个单元，含仓级文件）", pen.units.len()),
    );
    updates_checks(&good).await;

    // ── 元素库：删除必须真的从私库盘上消失 ─────────────────────────
    match elements_repo.as_deref() {
        Some(repo) => elements_checks(&good, repo).await,
        None => println!(
            "SKIP elements.* | 没给 --elements <私库根>：删除判据要读盘，跳过（不算通过）"
        ),
    }

    // ── Desk#77：config 面板的两条对表 ─────────────────────────────
    fs_dirs_checks(&good).await;
    config_skills_checks(&good).await;

    println!("DONE");
}
