# Desk-A9（#88）上游契约探索笔记（2026-12-03/04）

本笔记只记**探索期拿到的上游事实**，不是实现文档。票体（`gh issue view 88`）与
`AGENTS.md` / `wire.md` / `坑.md` 仍是权威；这里的每条都注明了来源与可信度。
**C6 wraps 未拍板**，一切 wraps 相关不写代码。

## 1. 已确认的上游契约事实

### Nous #145（PROTOCOL 4 / pi.ext 文档 / snapshot / memo）—— CLOSED

- `pi.ext` 文档：**每会话每扩展一份，key = 扩展名，value = `{ version, state }` 全量值**
  （不是 delta）。`history: "rewindable"`、`fork: "asOf"`（fork 拿到分叉时刻的状态）。
- 握手帧携带**已提交** state；任务 resume 时宿主先投影 state 再调扩展。
- schema 版本不匹配走 `task_too_old` 同构拒绝，**不静默降级**。
- `PROTOCOL` 3 → 4：帧里加 state / snapshot / memo 的通道。**已装扩展需重编**，
  升级路径写进 decisions.md（Desk 侧：判据 1「PROTOCOL 3 扩展显示需重编」的依据）。
- 纯度纪律：hook 只读宿主喂的已提交状态，不持跨调用可变状态。

### Nous #143（Registry 发布语义，六条 Rules）—— CLOSED

- 内置任务永远在场、不可卸载；名字唯一性（section key 匹配 `^[a-z][a-z0-9_-]*$`，
  `instructions` 保留给 agent 的 instructions）。
- `install()` **先验证后发布**：按替换后的形态验整个 registry，不合法就抛且**什么都不发布**
  → Desk 判据「非法 registry 拒绝发布时原清单/能力仍在，错误原样可见」。
- 发布是同步的、不调扩展回调；**没有批量**：扩展是重载单位，重装同名扩展一次发布原位替换
  → Desk 判据「同名扩展 reload：已开始调用与下一 phase 的代码版本由引擎说明」。
- 不可变；按名解析（selection / wrapper 目标里传旧对象解析为当前同名扩展）。
- **会话的扩展选择按名字存 `pi.agent`，重载后按名字重解析；存的名字比代码长寿**：
  扩展卸载后，选它的会话只是不再得到它，装回即恢复 → Desk 判据 5 的依据。

### Nous #148（段渲染吃文档 + 合并 pi.system 写路径）—— CLOSED

- 段渲染吃 `pi.ext` 文档投影的 state / snapshot / shown（从已提交 `pi.system` 重放）。
- 消掉内存 `shown` 缓存；`pi.system` 写路径只剩 Session commit 线一条。
- 分家写清：会话内（hook 决策 / state / tool-result / 段文本）→ 会话 commit 线；
  全局生命周期（装 / 卸 / 禁用 / 熔断审计、崩溃计数）→ 自己的存储，**不属于会话回放域**。
- Desk 侧（判据 8）：只回归系统 entry 的显示 / 导出，**不维护扩展段缓存**。

### Nous #153（pi.live 提交纪律）—— CLOSED，但与本票关系弱

- 每次状态转换一次提交；工具槽 pending → running → done/error 各自带提交。
  （Desk-A9 判据 4 的「相关 pending gate / parked call 的变化通过引擎事件恢复」依赖
  这条：状态转换有提交 → 快照/事件能看见。）

## 2. 探针实测（引擎产物：`/workspace/bin/nous-app-0.1.50`）

### 版本（重要：这份产物与 wire.md 引用的那份**不是同一个 build**）

```
nous-app 0.1.50 (build 51fa761b, x86_64-unknown-linux-musl)
```

- wire.md 引用的 0.1.50 是 `f555d43a`（x86_64-unknown-linux-gnu），那份有
  `capabilities.agent`（contract 2）。**这份 `51fa761b` 报 `contract: 1`，
  没有 `agent` 块**（实测 `keys: [contract, modules, resources, resumeOrphans,
  runtime, server, services]`）。
- 后果：`check-desk.sh` 的 `sse.snapshot.envelope.session` 在这份产物上
  **FAIL（None）**，`sse.snapshot.cut.seq` / `sse.snapshot.live` SKIP。
  **不是 Desk 的适配坏了**——是产物没有 agent 块。Desk 认 contract 2，
  要么换产物（找 `f555d43a` 那份），要么把 check-desk.sh 在这份产物上的
  红记成「产物缺声明」而非「适配回归」。**这是遗留项，见 §4。**

### `GET /v1/extensions`（种子：native-one 原生清单 + old-js 老 JS 清单）

```json
{ "items": [
  { "name": "native-one", "version": "0.1.0", "kind": "native", "category": "工具",
    "summary": "探针种的原生扩展", "core": false, "loaded": true,
    "pid": null, "state": "crashed",
    "error": "extension native-one is not running" },
  { "name": "old-js", "version": "", "kind": "legacy-js", "category": null,
    "summary": null, "core": false, "loaded": false, "pid": null,
    "state": "crashed",
    "error": "legacy-js: TS 时代的 JS 插件（index.js + defineExtension）新运行时装载不了：\n扩展已换成原生进程 + 协议握手，需按 nous-ext-sdk 重写" } ] }
```

- **`loaded: true` + `state: "crashed"` + `pid: null` 同时出现**：这正是判据 2
  说的「不能只凭 pid 存在或 state=running 宣称 hook 已生效」——这份产物上
  **连 pid 都是 null**，「进程活着」与「定义已发布且兼容」必须分开显示。
- `artifacts/<name>.json` 缺失时 native-one 也 crash（`spawn: read …: No such file or
  directory`）；补了 `{"protocol":4,"hash":"abc"}` 之后**仍然** crashed
  ——这份产物的 spawn 还要别的东西（或 hash 对不上），**没探到底（上游探索已叫停）**。
- `POST /v1/extensions/reload` 回 `{"reloaded":[]}`（合法 JSON，reload 通道在）。

### `POST /v1/extensions/probe`（只读探针）

- native-one：`{"steps":[{"step":"manifest","ok":true,"detail":""},
  {"step":"spawn","ok":false,"detail":"spawn: …artifacts/native-one.json 缺 hash"}],
  "ok":false,"elapsedMs":0}` —— **失败即停**（invoke / teardown 不出现），
  `detail` 原文照登。与 wire.md「五步封闭取值」一致。
- old-js：probe 直接回 `{"error":"legacy-js: …"}`（非 2xx 原文透出）。

### 会话文档面（探索被叫停，只拿到空结果）

- `GET /v1/documents/pi.ext` 与 `pi.agent` 在**空会话**上回**空**（两空格），
  `GET /v1/sessions/:id/events` 的流没抓到（ssh 会话被掐）。**没验到** `pi.ext`
  的真实形状（value = `{version, state}` 来自 #145 票体，不是产物实测）。
  wire.md 的 `snapshot.documents[].value` 是引擎原文、客户端不解释业务含义 ——
  Desk 侧要按票体契约建强类型（与 pi.inbox 同一套做法）。

## 3. Desk 侧现状（探针探索之外，已在代码里读过）

- `capability.rs` 已有 `AgentCapabilities`（`agent.extensions` 块：`protocol` /
  `state_document` / `reload` / `probe` / `registry_refresh`），`agent_gate` 是
  九项能力判定唯一处。**没有任何消费口**（`AgentExtensions` 的五个字段目前
  只有解析，没有 gate / UI 读）。
- `GET /v1/extensions` 的强类型（`Extensions` / `ExtItem`）已存在；`ExtRow` /
  `ext_rows`（`resources.rs`）把 `items[]` 摊平成行，`state == "running"` 才
  判 `ExtKind::On`，**否则一律 Failed**（现有分档没有「进程活着但定义不兼容」
  这一档 —— 判据 2 要求加）。
- `resource_ext_toggle` / `resource_ext_reload` / `ext_batch` 已在装 / 卸 /
  reload 后 `load_resources(true)` 重拉清单；**reload 后没有重探 capabilities**
  （判据 4：capabilities 变化后按钮 / 键盘 Action 同步开关 —— 能力刷新只走
  `capability.rs` 单点，需要 Desktop 侧一个「重探 caps」入口）。
- `toggle_module`（settings.rs）：写穿 `POST /v1/modules/:name/enabled` 后
  `connect()` 全量重连。**模块启停会连带能力变化** —— 这是现有唯一一条
  「capabilities 变化后 UI 同步」的路径，可作为 reload 后重探 caps 的先例。

## 4. 遗留项 / 卡点（2026-12-04 更新）

1. ~~产物与 wire.md 不同 build~~ **已定夺（父会话）**：验收一律用
   `/workspace/bin/nous-app-main`（build `be6fb49d`，含 #156 信封 + `agent` 块，contract 2）；
   release tag 产物（`51fa761b`）不用于验收。坑已记入 `坑.md` 2026-12-04 那条。
2. `pi.ext` 真实夹具没拿到（空会话 + ssh 被掐）。按 #145 票体契约建强类型，
   真夹具待上游（同 pi.inbox 的「被上游阻塞」做法）。
3. native-one 的 spawn 失败原因没探到底（缺 hash 之后仍 crashed）。
4. C6 wraps 未拍板：不写任何 wraps 代码（判据 9 / 边界）。
5. **外观**：判据要求「扩展详情若增加能力 / 协议区块或新状态，先出 HTML demo」。
   判据 2 / 3 的新状态文案（「进程活着」vs「定义已发布且兼容」）还没做 demo ——
   按 AGENTS 硬规矩，**动 Rust 前先出 demo 等用户挑**。
