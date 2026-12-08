# wire — 我们和 qrd3wh 之间的线

引擎是 `qrd3wh`（Nous 的 session 块）。这份抄的是**此刻**的协议，
字段是从引擎 `server.js` 和真实消费方 `bjes6b` 里读出来的，不是文档里的。

**这一份会漂。** 引擎加字段是常态。我们只依赖下面「我们依赖」列出来的字段，
其余字段一律 `serde_json::Value` 收着透传，不碰、不 `deny_unknown_fields`。

---


## 这份合同**不完整**（2026-11-18 摸清）

`crates/nous-engine/src` 实际调用的端点数与本文件写了多少条**不相等**（这两个数一直在变，
别抄具体数字 —— 抄了就会在某次改动后变成假话）。要看真数，直接问代码：

```sh
rg -o 'v1/[a-z0-9/{}:_-]*' crates/nous-engine/src | sort -u | wc -l   # 客户端在调
```

正文没写、代码在用的那些，列在文末「合同外调用」。

这不是谁偷懒：本文件抄的是「我们**依赖**的字段」，而下面这些端点我们是**整包转发**
（`serde_json::Value` 进、`Value` 出，不看里面），所以当初没写进来。但后果是 ——
**只看这份文件会以为某些调用没有依据**。改客户端调用前先扫一眼文末那节。

## 与 Rust 版 Nous 的关系

Nous 已重写成 Rust（一个进程 `nous-app`，`board` / `block` / `resolve` 都没了）。

**别再手工维护「哪条做没做」的表。** 那张表一定是快照，追不上引擎：2026-11-21 它还写着
「`presets` 先不做」「`archive` 能力表关掉」「`messages` 没回复」，而这三样当时都已经上线。
照抄它的结论就是拿过期清单当活列表。

**唯一权威是运行时**：`GET /v1/capabilities` → `modules[].enabled` + `reason.code`。
客户端开机打一次，入口灰不灰只在 `crates/nousdesk/src/capability.rs` 判一处；
不知道自己该要什么的时候，问这个端点，别查文档、别猜。

这份文件只记**我们依赖哪些字段**（下文各节），不记模块的完成度。

---

## 通用

- 会话 id 是 **数字**（不是字符串）。`GET /v1/sessions/:id/...` 里的 `:id` 是数字。
- 列表里 `busy` 是 `"queued" | "running" | <task state kind> | null`，不是布尔。
- 错误形状统一 `{ error: string }`，状态码跟着语义走（400 / 404 / 409 / 500…）。

## 我们用到的端点

### GET /v1/sessions

会话**树**（不是列表）。返回 `{ items: [...] }`，**新的在前**。

每条的形状：

```
{ id, name, parent: {id, at} | null, owner, model: "provider/modelId",
  thinkingLevel, thinkingLevels: string[], skills: string[], template: string|null,
  readOnly: bool, busy, updatedAt: number | null, last: {id, kind, text} | null,
  archived: null | {at, gen, purged} }
```

我们依赖：`id` `name` `parent` `model` `thinkingLevel` `readOnly` `busy` `updatedAt` `last` `archived` `pinned`。

- `pinned` 由内核算好：置顶在前、其余保持原序。客户端只读它分组，不自己存置顶表。

- `archived` 是**归档墓碑**，`null` = 没归档过（捞回之后也回到 `null`），对象 = `{at, gen, purged}`，
  `at` 是 epoch **毫秒**。老引擎整个字段缺席时也是 `null` —— 别当布尔用，也别拿它判断
  「这一行要不要显示」（那个由引擎默认藏掉，见下面 `archive`）。

- `updatedAt` 是这条会话**最后一次落库**的时刻，epoch **毫秒**，可能是 `null`。
  `null` 不是 bug：引擎只记「自己看着它写的那些」，重启前的老会话就是空的 ——
  显示相对年龄（5m / 3h / 2d）就用它，**别用 `last.id` 假装时间**，也别拿文件 mtime 冒充
  （拷贝一份盘会让每条会话都变成「刚刚」）。

- `parent != null` = 这是一条 **fork 分支**。bjes6b 手机端把它全滤掉，只认主线。
  桌面端要不要显示分支是产品决定，别在客户端里猜 —— 真要做 fork 走 `POST /v1/sessions/:id/fork`。
- `last` 是最后一条 entry 的摘要（`{id, kind, text}`），用来画列表预览。它可能为 null。
- `skills` / `template` / `thinkingLevels` / `extensions` 是**生效值**，不是请求值 —— 拿来画勾，
  别自己猜。引擎改这些字段，列表预览不受影响，只有详情面板受影响。

### GET /v1/sessions/:id/entries

历史。返回 `{ items: [{id, kind, text, parent, contextExcluded?, contextExcludedBy?}], next }`，
**新的在前**，客户端要翻正。

- `kind` 有 `pi.user` / `pi.assistant` / `pi.system` / `pi.tool-result` / `pi.context-edit` 等。
  桌面端至少处理 `pi.user`（右气泡）和 `pi.assistant`（左气泡），其余降级显示，别崩。
- `parent` 是 entry 的父指针，和会话树的 `parent` 不是一回事。
- `next` 是分页游标，`?limit=` 上限 1000。
- `contextExcluded` / `contextExcludedBy`（Desk-A6R1 / #93，内核 Nous#167 加法键）：
  这条 entry 现在是不是被排除在模型上下文之外，以及**让这次排除生效的**
  `pi.context-edit` entry id。`restore` 之后回到 `false` / `null`；老引擎两个键都缺席
  = 没排除（读法是**缺省即否**，`nous_engine::types::Entry::context_excluded`）。
  这是引擎算完的投影**结论**。重连 / resync / fork 后**只信这里** —— 桌面端的落点是
  `history::merge`：快照是**按 durable id 覆盖**（同一 id 的内容换掉），不是把本地历史
  整份丢弃，所以投影键跟着同 id 的替换一起被盖掉。唯一的本地写入是 `entry_appended` 的 `pi.context-edit`
  帧（Desk-A6R2 / #94）：那帧没有投影键，Desk 把 `edits` 落到**目标条目自己的**
  这对字段上（latest-wins 按审计 entry id），**不另存一张排除表**。
  `items[]` **不带** `edits` —— 审计原文只能从 `entry_appended` 那帧或投影字段看。
- `next` 是分页游标，`?limit=` 上限 1000。**不带 `limit` = 引擎的默认页，就是上限
  1000 条**（`ENTRIES_MAX_LIMIT`）—— 一屏只要几十条，所以客户端自己显式要小页。
- 游标是**不透明串**（`d<base36>`）：客户端只许原样回传，不解码、不换算页码；
  伪造的游标与 `limit=0` 都是 400（不当成功、不重试）。
- **客户端怎么翻**（Desk#100，`crates/nousdesk/src/paging.rs`）：首屏要 100 条；
  主视图滚到顶附近（160px）且 `next` 非空时自动拉更早的一页，翻正后按 `entry.id`
  幂等 prepend（`history::merge`）。前插之后视口钉在原来那条 entry 上
  （`paging::Anchor`，按 durable id 找回来，不按下标），`nav.main_from` /
  目录高亮这些**下标型的指针**跟着 entries 一起挪。

#### entry 边界：七种公开 entry vs 文档 / 任务 record（Desk-A10 / #89，Desk-A6R1 / #93）

上游 `crates/Pi/Durable/src/session/entries.rs` 的 `ALL` 是七种公开 entry：
`pi.user` / `pi.assistant` / `pi.system` / `pi.tool-result` / `pi.reset` / `pi.compaction` /
**`pi.context-edit`**（#93 承接的那一种）。
其余（`pi.live` 的 checkpoint、`pi.memo`、`pi.signal`、`pi.usage`、`pi.ext`、`pi.inbox`、
`pi.agent`）是**文档 / 任务 record**，不是 entry —— 客户端在历史 / 目录 / 导出 / 搜索里
一律不当聊天正文（`crates/nousdesk/src/history.rs` 的 `is_internal` 是唯一名单）。

- `pi.compaction` entry：`{id, kind, text: 摘要正文（带 <summary> 壳）, parent: 第一条保留的
  entry id}`；上下文边界 `context.boundary.kind = "pi.compaction"`、`head = 第一条保留的 entry`。
  它不是用户气泡、也不是 assistant 回答 —— 导出画成压缩边界，目录只标边界不占一轮。
- `pi.tool-result` entry：`model[0]` 里有 `toolCallId` / `toolName` / `isError` / `durationMs`；
  嵌套调用的 callId 含 `/`（两级身份）。目录按 **callId** 数工具（同一条结果重放不涨），
  导出按结果 entry 折叠；**不凭 `live.nestedTools` 伪造一条历史消息**。
- `pi.system`：`write` 落地 / 系统提示变更，不是用户消息也不是回答；目录算「写入」，
  列表摘要只说「系统提示已更新」，导出只留一行引用（不把整段系统提示倒进聊天）。
- `pi.reset` / `pi.compaction` 都是边界：reset 开新上下文，compaction 只压缩旧上下文；
  旧 entry 都仍在库里（可查看 / fork / 导出）。
- `pi.context-edit`（#93）：**不是边界**，是一条审计记录 —— `edits` 里是
  `omit`（排除）/ `replace`（恢复，带 `messages` 原文）的完整数组，谁被改了看
  `entryIds` / 目标的投影字段。它的 `text` 是空串（没有 `model` 正文），
  所以按「有没有正文」过滤的列表天然不画它；要不要给一行「已排除 N 条」的折叠行是
  Desk#94 的决定，协议层只保证这条 entry 读得到。

⚠ **`entry_appended.entry` 是库里的原始 record**（`Nous/Sessions/src/project.rs` 的
`entry_events` 直接 `serde_json::to_value(entry)`）：正文在 `model[].content` 里、父指针叫
`head`，**没有** `/v1/entries` 投影的 `text` / `parent`。客户端转换时按引擎
`storage::entry_text` 的同一口径取最后一条 model 消息的正文，`head` 当 `parent`
（`crates/nousdesk/src/live.rs` 的 `entry_of_kind`）。

**客户端对账口径**（Desk-A10）：历史按 durable `entry.id` 去重；`entry_appended` 增量与
重连快照里的全量历史都并进当前历史（不整份替换）；`GET /v1/entries` 整份替换时用
`pi.live.run.inputs` 的 submission id 对账乐观气泡（已 placed 的不再补），未 durable 的才补。
未读仍只认 `/v1/unread` 的引擎水位，客户端不按本地条数数。

### POST /v1/sessions/:id/messages

body `{ content, requestId?, waitMs?, whenBusy?, onAbort? }`。

- `requestId` 是幂等锚：重连重发同一句拿到同一次提交，不会答两遍。**桌面端一定要传**。
- 不传 `waitMs` 时立即回 `202 { submissionId, status: "queued" }`，真正的流走 SSE。
  桌面端就按这条来：发消息 → 拿 202 → 靠 SSE 收内容。别用 `waitMs` 等同步。
- Desk-A4（#83）：忙时发送带 `whenBusy`（取值域以 `capabilities.agent.whenBusy` 的
  封闭清单为准；部署引擎收 `queue` / `interrupt` / `followUp`，`followUp` 是 `queue`
  的别名；`steer` / `reject` 回 400 —— Desk 的能力门把它们拦在发送之前）。
  `onAbort`（`withdraw` / `keep`）按 `SubmissionDraft` 契约发；部署引擎的 HTTP
  `SubmitBody` 还没这个字段（未知字段被忽略），引擎接线后自然生效。
  **旧值迁移**（`queue` / `interrupt` → 新值域）由 Nous #156 决定，Desk 不自造映射：
  能力门说收哪个就发哪个。

### POST /v1/sessions/:id/context/exclusions（Desk-A6R1 / #93，内核 Nous#167）

让模型**看不见**若干条 entry，或把看见的权利还回去。只写一条审计 entry
（`pi.context-edit`），不改老 entry 一个字节 —— 所以它能撤销、能审计、不影响导出。

请求：

```json
{ "action": "exclude", "entryIds": [42, 43], "requestId": "ctx-8f21" }
```

- `action` 封闭两值：`exclude` / `restore`（别的值 400）。
- `entryIds` 必填、非空；乱序 / 重复都收，引擎去重后按**升序**（规范顺序）落库与回执。
  Desk 侧**不排序、不去重**（`ContextExclusionsRequest` 原样发）—— 规范顺序是引擎答的。
- `requestId` 必填，是**会话级**幂等锚（与 `POST /messages` 共用同一个名字空间）：同锚
  重放回第一次的回执、不新增 entry。重试必须带同一个锚（键名写成 `request_id` 会被引擎
  静默丢掉，幂等分支根本不进）。
- 未知键引擎一律忽略（协议哑，服务端不加 `deny_unknown_fields`）。

成功 200：

```json
{ "requestId": "ctx-8f21", "status": "done", "entryId": 57, "entryIds": [42, 43] }
```

- `entryId` 是这次追加的 `pi.context-edit` entry；**`0` = 这一批没有任何状态变化**
  （例如重复 exclude 一个已经排除的目标），于是没铸 entry，只有幂等锚更新。`0` 不是
  「第一条 entry」，也不是错误。
- `entryIds` 是**请求**去重后的规范顺序；真正改变的子集藏在审计 entry 的 `edits` 里
  （`/v1/entries` 的 `items[]` 不带 `edits`）。

| 码 | 什么时候 | Desk 这边怎么处理 |
|---|---|---|
| 200 | 写成 / 幂等重放 | 收下回执；条目的排除状态**不自己改**，等投影字段（`/v1/entries` 或重连快照） |
| 400 | body 不合法 / 目标不在活动窗口 / 工具组只选了一半 | `refusal_of` 拆成 `Invalid`：改请求。工具组那条另带机器可读的 `gaps`（`[{callId, selectedEntryId, missingEntryId}]`），**别解析 `error` 字符串里的 id** |
| 404 | 会话不存在 | `MissingSession`：不许当成功 |
| 409 | **会话正忙**（`pi.live.run` 非 null）：**不排队** | `Busy`：等这一轮跑完再发（`requestId` 可复用）。`EngineError::retryable()` 对 409 是 **false** —— 不许自动退避重发 |

为什么忙时 409 而不是排队（`decisions.md` 那条）：排除改变的是**下一轮**的取材，轮到一半
改它只会让人看不懂这一轮的答案；这一轮结束之后重发很简单。

语义边界（Desk 只依赖这几条）：

- **SSE 不新增事件族**：这次写就是一次普通提交 → `entry_appended`，`entry` 是库里的原始
  record（`kind: "pi.context-edit"`，`edits` 是**完整数组**，`replace` 带 `messages`）。
  这一帧**没有**投影字段（`text` / `parent` / `contextExcluded`）—— 重连拿 `snapshot`
  才是权威面。
- **Desk 侧消费（#94，一帧到位）**：`history::project_context_edit` 按 `edits` 写目标条目
  —— `omit` → `contextExcluded: true` + `contextExcludedBy: <审计 entry id>`；
  `replace` → `false` / `null`（正文由引擎从库里读回，Desk 不回传）。写完之后
  **不再发** `GET /v1/entries` 补灰态。这一帧走既有通道、**不参与 16ms 合帧**
  （只合 `message_update`），所以一次 POST 一帧、不攒不合并。带投影键的帧（快照）
  以投影为准，Desk 不再按 `edits` 推一遍。**不存第二份排除表**：灰态就是每条 entry
  上的那两个字段。迟到的旧审计不许盖掉更新的决定（按 `contextExcludedBy` 比 id）。
- **fork**：不复制 entry，只写 `parent.at`。排在 fork 点之后的 context edit 子会话读不到；
  排在 fork 点之前（含 fork 点本身）的照旧生效。
- **compaction**：摘要取材与 `active_messages` 用**同一份** omit / replace，被排除的内容
  不会进下一次摘要；`restore` 之后原文重新进上下文。`pi.context-edit` **不是**上下文边界
  （边界只有 `pi.reset` / `pi.compaction`）。
- **usage**：不记账（排除 / 恢复不产生 token）。把当前活动窗口**全部**排除，下一轮可能
  收敛成 `unanswered`（`reason: "nothing_to_answer"`）—— 那是调用方自己的选择，不是引擎坏了。

✅ **这条端点已落活**（2026-12-09 核对）：`nous-app 0.1.50 build bb04cfac` 的
`/v1/_routes`（192 条）里有它，`agent.features.contextExclusions` 声明为 `true`。
Desk 侧入口的门仍是 `capability.rs` 的 `Feature::ContextExclusions`（**只读声明，不靠
404 猜**）：老引擎没声明 / 声明 false 时入口与键盘 Action 一起灰掉。`dead_paths.rs`
那条等票已整条搬进 `ENGINE_ROUTES`，`routes.json` 与 `capabilities-agent.json`
两份夹具同场按真产物重抓（191 → 192、features 多一格 `contextExclusions`）。

### GET /v1/sessions/:id/events —— SSE

连上先推一帧 `snapshot`，然后是增量事件。**这是桌面的心跳，也是最容易写坏的一层。**

事件类型（`event.type`）。**每一帧都带信封**（见下面「帧信封」）：

| type | 我们依赖什么 | 备注 |
|---|---|---|
| `snapshot` | `generation?.message`；`entries[].model[].timestamp`；另有 `live` / `tasks` / `submissions` / `documents` / `signals` / `context`（见「首帧」一节） | 重连第一帧 + **完整基线**（同一读事务、同一 `seq` 切点）。**`entries` 是唯一的时间源**：`/v1/entries` 不给时间（引擎的 `activity.json` 只按会话记一个时刻），按天分组目录读这里 |
| `message_start` | `message.role === "assistant"`；`messageId` | user/system 也发，只有 assistant 该开口一个气泡 |
| `message_update` | `changes[]`；`messageId` | 见下 |
| `message_end` | `entry.kind === "pi.assistant"` 时收尾；`entryId` | 助手气泡结束，把攒的字定稿。**一条 message_end ≠ 整轮结束**（Desk-A1 #80）：整轮收场看 run 没了——`run_end`（未知关键帧）触发权威重拉，新快照里 `live.run` 缺席才是终态真相 |
| `entry_appended` | `entry.kind` | 别的标签页 / 客户端加的东西；`pi.user` `pi.tool-result` 才补 |
| `submission` | `record.status === "unanswered"` 时弹错误；`submissionId` `requestId` | `record.reason` / `record.detail` 是「没答上来」的原因。Desk-A1 按 reason 分语义：`turn_limit`（轮数上限）/ `reset`（会话重置）/ `abort`（按预期中止，不出红条）/ `model_error` / 真 unanswered——**不全部画成同一种红错** |
| `task_failed` | `message` `taskId` | **只在任务进入终态且 `outcome.status == "failed"` 时发**；中途状态与成功的终态都不发。**不带前台/后台归属** —— 后台任务（afterRun / compaction）失败不许被当成前台这一轮失败 |
| `tool_execution_start` | `toolCallId` `toolName`（嵌套的另有 `parentCallId`） | 开一个工具卡片 |
| `tool_execution_update` | `toolCallId` `output` | `output.append` / `output.set` 追加 / 覆盖 |

#### 工具槽的完整形状（Desk-A2 / #81）

`live.tools[]`（顶层）与 `live.nestedTools[]`（嵌套，两级身份）字段对齐上游 durable 的
`SlotProgress` + 槽类型。Desk 全部具名收着，未知字段进 `extra` 透传：

```jsonc
// 顶层槽（模型发起的调用；参数在 assistant entry 里，槽上不编一份）
{ "callId", "name", "status", "taskId",
  "output": "只有跑着的时候才写；终态提交会把它清掉（结果 entry 接管）",
  "details": {}, "diagnostics": [{ "severity", "message", "code" }],
  "droppedBytes", "droppedLines", "unoffered", "entry" }
// 嵌套槽（工具内部发起的调用；自带实参）
{ "callId": "<父 callId>/<key>", "parentCallId", "parentTaskId", "taskId",
  "name", "status", "arguments": "实际执行的实参（修复 / beforeTool / 强转之后）",
  "output", "summary": { "isError", "durationMs", "usage", "error" },
  "details", "diagnostics", "droppedBytes", "droppedLines" }
```

- `status` 五值：`pending` / `running` / `sleeping` / `waiting` / `done`（引擎字面量，
  Desk **不枚举死**：未知新状态降级显示，不判成功）。
- `diagnostics` 的 `code` 是机器可读码（`invalid_park` / `tool_error` / `gate_unavailable`…），
  `severity: "error"` 的诊断 = **这张卡自己的失败**（fail-closed gate 决策、`ExecutionEnv`
  错误都走它），不是全局模型失败。
- park 事实（`sleeping` 的 deadline、`waiting` 等的 signal keys）在 `tasks[]` 的
  `state.until` / `state.signals` 里 —— Desk 恢复时间线时按 `taskId` 关联补进卡片。
- **没有 `tool_execution_end` 帧**：上游 Nous main（#156 之后）明确不发它
  （`nous-wire` 的模块注释：wire.md 只点名 start / update）。终态事实全在快照里
  （`status: "done"` + `entry` + 诊断）；万一将来引擎发了，它落「未知关键帧」→
  权威重拉 → 快照恢复照样对。Desk **不靠一个永不来的帧等终态**。
- 槽按**创建序**摆：父先于子、任务 id 递增 —— 客户端建树按这个序，不许按数组下标猜父子。

#### 帧信封：`sessionId` + `seq`（#156，Desk#79 承接）

每一帧都带两个**信封**字段（加法，事件体一个字段都不改）：

- `sessionId`（数字）：这一帧属于哪条会话。
- `seq`（数字）：这一帧对应的**提交序**。快照帧的 `seq` 是**切点**。
- `seqFrom`（数字，**只在合帧跨提交时出现**）：这一帧合并的第一条提交；`seq` 是最后一条。
  单提交帧不带它，客户端别把它当「总是有」。

规则：

- **`seq` 跳号不是丢帧。** 一条提交可以产 0 帧，客户端**不许**假设 `seq + 1`。
  唯一认丢帧的方式是连接被关。
- **同一份提交重放 = 逐字节相同的帧。** 客户端按身份（`seq` + 对象 id）去重，不按到达顺序。
- **状态转换不被文本合帧压住**：只有 `message_update` 参与 16ms 合帧；遇到别的帧先把缓冲
  冲掉再发它（`tool_execution_start` 不许等工具结束）。
- group commit（Nous D6 #155）不改变逐提交的 `seq` 与发布线序。

稳定身份（能挂对象的键，**不许**用数组下标 / 进程内计数 / 正文 / 到达顺序）：

| 对象 | 身份键 |
|---|---|
| 会话 / 提交 | `sessionId`、`seq` |
| run | `pi.live.run.taskId`（generation 的任务；**没有**单独的 `runId`） |
| 任务 | `taskId`（`task_failed.taskId`、快照 `tasks[].id`、`live.compactions[].taskId` …） |
| 提交 / 输入 | `submissionId`、`requestId`（幂等锚） |
| 工具调用 | `callId`；嵌套调用再加 `parentCallId`（=`<父 callId>/<key>` 的前缀） |
| 消息 / entry | `messageId`（= entry id）、`entryId`（`entry.id`） |

**流式中的那条消息还没有 entry id**：`message_update` 靠 `sessionId` + `seq` 关联（一条会话
同一刻只有一条 live generation；`pi.live.generation.startedAt` 是它的开始时刻）。它收尾时才
变成 entry。**`contentIndex` 是块下标，不是消息身份** —— 别拿它当 key 去重。

#### 首帧 `snapshot`：完整基线（#156，Desk#79 承接）

> **Desk-A1（#80）起，这份基线是桌面侧状态机的唯一权威**：SSE connection 归
> `nous_engine::link`；run / message / submission / task / inbox 五个维度全部从
> 「快照整份替换 + 增量事件」归账（`crates/nousdesk/src/session_state.rs`，纯 reducer）。
> 旧模型 `streaming + done` 两个布尔已删：一条 assistant message 结束 ≠ 整轮结束。

`snapshot` 是**替换基线**，不是叠加。它在**同一个读事务**里取下面这些，信封上的 `seq`
就是那个切点（不存在「快照到 N、另一个 GET 读到 N+10」）：

| 字段 | 内容 | 老客户端 |
|---|---|---|
| `session` | `GET /v1/sessions` 里那一条 | 同前 |
| `generation.message` | 正在生成的半截消息（= `live.generation.message`） | 同前 |
| `entries` | entry 历史，**新的在前**；唯一的时间源。每条带 `contextExcluded` / `contextExcludedBy` 投影（#93，加法键；老引擎缺席 = 没排除）。**#94：这份投影是权威面** —— 重连 / resync / fork 后按 durable id 覆盖本地灰态（`history::merge`，逐 id 替换而不是丢掉整份历史） | 同前 |
| `live` | **完整 `pi.live`**：`run`（`taskId` / `inputs` / `turns` / `first` / `afterRun` / `yield`）、`generation`（`attempt` / `startedAt` / `message` / `retry` / `deferred`）、`tools`、`nestedTools`、`compactions`、`compactionFailure`、`runFailure`。**这一项缺席 = 这条会话没有 `pi.live` 文档**（空会话 / run 从没跑过），不是 `{}` —— 判据是「`pi.live` 文档在不在」，不是「声明了就必须有」（真机踩过，见 `坑.md`） | 加法键 |
| `tasks` | 活的 `tasks` 记录（`status != "terminal"`），id 升序 | 加法键 |
| `submissions` | 还没收场的提交（`queued` / `placed` / `unanswered`），**id 升序 = 队列顺序** | 加法键 |
| `documents` | 会话作用域文档的当前值 `[{documentId, kind, key, value}]`：`pi.inbox`（队列）/ `pi.agent`（设置）/ `pi.live` / **`pi.usage`（用量账本）** …。`value` 是**引擎原文**，客户端不解释它的业务含义；`/v1/stats/*` 才是用量投影，Desk 不从 `pi.usage` 自己算账单 | 加法键 |
| `signals` | 还没消费 / 没过期的等待键：`{taskId, signal, version?, key, deadline?, arrived}`。`arrived:true` = 值已到、任务还没消费（early signal） | 加法键 |
| `context` | 当前上下文起点：`{startEntryId, boundary:{entryId, kind, head}}`。`pi.reset` 的 `head` 是自己；`pi.compaction` 的 `head` 是第一条保留的 entry（库里渲染成 `parent`）；两者都没有 = `startEntryId:null`（从第一条起）。**它只说边界，不是排除集合** —— 条目级排除看 `entries[].contextExcluded`，别拿这个对象推（#93）。Desk 用它画目录「起点之前」的灰段（`GrayCause::Reset`），与条目级排除（`GrayCause::Excluded`）分开标记（#94） | 加法键 |

**慢消费者：`broadcast::Lagged` 后关流，不 `continue`。** 服务端不替客户端重放补丁流
（`docs/streaming.md` §2.2：补丁流不是可独立应用的快照）。落后超过通道容量、或未发送
字节撞 1MB 硬顶，这条 SSE 连接就被关闭；客户端重连拿一份新 `snapshot`。没有
`resync_required` 事件 —— 关流本身就是信号，少一种客户端必须解释的帧。

### Reset / Handoff（Desk-A6 / #85）

`reset()` 开一个新上下文：**模型不再看见旧 entry，旧 entry 留在库里**（可查看 / fork /
导出）。它不是删除、归档或 compaction（那三件事各有各的入口；`pi.compaction` 的边界
见 Desk-A7 / #86）。

**HTTP 面（Desk 侧预期，引擎未接线）**：`POST /v1/sessions/:id/reset`，body
`{ handoff?, requestId }`，回 `{ submissionId, entryId, status }` —— 与 Nous durable
`session::commands::reset()` 的 `ResetRequest` / `ResetOutcome` 逐键对齐：

- `handoff: None` = 从零开始；`Some(text)` = 带交接说明（引擎原样写进 `pi.reset`
  entry 的 `model`，role user —— **Desk 不自己拼摘要**）；
- `requestId` 是幂等锚（同锚重放 = 第一次的回执）；
- 空闲落地：`status: "done"`、`entryId` = 新建的 `pi.reset` entry；忙时排队：
  `status: "queued"`、`entryId: null`，落地由引擎在工具轮边界做 —— 当前 run 以
  `unanswered` + reason `reset` 结算（**不是模型故障**，Desk 不出红条），排队输入
  在新 context 里跑。

⚠️ **今天部署引擎（Nous main）没有这个端点**：`capabilities.agent.features.reset`
与 `features.handoff` 都是 `false`（「只有库面，没有 /v1 入口」）。Desk 的手动 reset
入口按声明灰掉（理由「服务端未声明这个功能」），引擎接线翻 true 才亮 —— **不靠 404
猜**。路径若上游另选，改 `client.rs::reset_session` 一处。

**历史里的边界（客户端渲染依据）**：`GET /v1/entries` 与快照 `entries[]` 里的
`pi.reset` entry：`{id, kind:"pi.reset", text: handoff 正文或 null, parent, head: <自己的 id>}`。
`context.startEntryId` 就是它 —— Desk 拿 entry id 画上下文分隔线（旧 entry 在下方
照常可查看）。工具 `control.handoff` 自动落地时写同一条 reset，**run 继续**（下一次
模型请求进新上下文）；本轮所有调用都带 `terminate` 时 run 在 handoff 之后结束 ——
两种收尾按引擎事件显示，Desk 不推。

`message_update` 的 `changes[]` —— **全集来自 pi-durable 的 `MessageChange`**
（`node_modules/@earendil-works/pi-durable/dist/harness/events.d.ts`），不是猜的：

```
{ type: "text_start" | "thinking_start" | "toolcall_start", contentIndex, block }
{ type: "text_delta" | "thinking_delta", contentIndex, delta }
{ type: "toolcall_delta", contentIndex, path, delta }
{ type: "block", contentIndex, block }     → 整块替换，该块后续变化都在这一批里
{ type: "message", message }               → 整条替换，以它为准
```

**只在 `text_delta` 上动字符串是不够的**：块的开头走 `text_start`（`block.text` 已有全文），
跳过它就等于把第一段吞掉。`thinking_*` 是思考不是正文，别往气泡里塞。

其他事件的全集（同一个 d.ts 里的 `AgentEvent`）还有 `run_start` / `run_end` / `turn_start` /
`turn_end` / `inbox_update` / `agent_changed` / `usage_changed` / `auto_retry_start` /
`auto_retry_end` / `deferred_poll` / `tool_execution_end` / `compaction_start` / `compaction_end`。
加事件不该让我们编译失败 —— 但**未知不等于没发生**，见下一条。

#### `pi.inbox`：排队队列（#156 §6，Desk#79 承接强类型）

`snapshot.documents[]` 里 `kind == "pi.inbox"` 的那份文档，`value` 是引擎的 `InboxState`：
一个**有序**的排队项表。强类型在 `crates/nous-engine/src/inbox.rs`（`InboxState` / `InboxItem`）。

形状的真相是引擎 `crates/Pi/Durable/src/harness/inbox.rs` 的 `InboxItem`（Nous#150 / D1，CLOSED），
**内部标签枚举 `mode`**：

```jsonc
{ "items": [
  { "mode": "steer",    "id": 51, "content": "插一句", "onAbort": "keep" },
  { "mode": "followUp", "id": 52, "content": [{ "type": "text", "text": "追问" }] },
  { "mode": "write",    "id": 53, "entry": { "kind": "pi.system", "data": {} } }
] }
```

| 字段 | 含义 |
|---|---|
| `mode` | `steer`（插进当前 run 下一步）/ `followUp`（排到 run 之后）/ `write`（落一条 entry、不产生回答） |
| `id` | **对应的 submission id**（`InboxItem::id()` 的语义）。`steer` / `followUp` / `write` 都有 |
| `content` | `steer` / `followUp` 的用户输入（`UserInput`：字符串或段落数组，引擎侧也是 `Value`，原样透传） |
| `entry` | `steer` / `followUp` 可选的 `{kind, data}`；`write` 必有的 EntryDraft 原文 |
| `onAbort` | 只有 `steer` / `followUp`：`"keep"`（abort 时留着）/ `"withdraw"` 或缺席（撤掉） |

**三条硬规矩（踩错就是队列顺序误判）**：

1. **队列顺序 = `items[]` 数组顺序。** 客户端**不许**按 `submission.id` 升序自己重排。
   steer / followUp 混合、abort `keep` / `withdraw` 之后，id 顺序与真实队列顺序会不一致
   （`inbox.rs` 的 `queue_order_is_array_order_not_id_order` 就是这么钉的）。
2. **item 与 submission 靠 `id` 关联**，不是下标、不是到达顺序（`InboxState::resolve`）。
3. **未知字段原样透传**（每个结构体 `extra`）；**未知 `mode` 不崩**（落 `InboxItem::Other{raw}`）。
   所以就算引擎将来加第 4 种 mode，也只会落 `Other`，不会把整条会话流打断。

> ⚠ **被上游阻塞**：目前**没有任何已发产物能给出「填了内容的」`pi.inbox` 真实夹具**——
> `nous-app 0.1.50`（build `f555d43a`）在这些 faux 场景里根本不写 `pi.inbox` 文档（真机验过：
> 发 `followUp` 直接 `done`、库里没有 `pi.inbox` 记录），而 `Nous/Server/src/scenarios.rs` 的
> `steer-followup` 场景手写了一份 `{kind, submissionId, requestId}` 的桩，**和上面的真实契约
> （`mode` / `id` / `content`）对不上**。所以本强类型是按 `Pi/Durable/src/harness/inbox.rs`
> 的**源码契约**建的（Nous#150 CLOSED），**不是**按已发产物验的；等 Nous 修好场景（或发出真会
> 落 `pi.inbox` 的引擎）后补一份真夹具再回填。详见 `验证.md` 2026-12-03「被上游阻塞」。

#### `pi.usage`：会话的用量账本（Desk-A8 / #87，Nous#152 / D3 已落）

`snapshot.documents[]` 里 `kind == "pi.usage"` 的那份文档，`value` 是引擎的用量账本：

```jsonc
{ "models": { "provider/modelId": Usage }, "tools": { "toolName": Usage } }
```

- `models` 收 assistant entry 与压缩摘要（后者没有 entry）的 `usage`，按 `provider/modelId` 归桶；
- `tools` 收工具结果（含嵌套调用）的 `usage`，按工具名归桶（工具的花费没有模型身份）。

强类型在 `crates/nous-engine/src/usage.rs`（`UsageDocument`）。三条硬规矩：

1. **桶值是 `Value` 不定长**：provider 可能多给 `imageOutput` 之类计数器，解成定长结构
   会静默丢掉没见过的键（上游 `usage.ts` 的 `addUsage` 就是逐键累加）。
2. **桶键是 durable 身份**：`provider/modelId` 与工具名，不是数组下标。
3. **未知字段原样留着**（`extra`），`deny_unknown_fields` 一律不用。

`usage_changed` 事件（`CRITICAL_FAMILIES` 前缀 `usage_`）触发权威重拉（同未知事件族），
同时 `Live::ingest_into` 置 `usage_dirty` 软失效 —— UI 下次打开账单屏时重拉，
不随 token 每个 delta 拉全量或重建六屏（Desk-A8 判据 5）。

#### `pi.ext`：扩展的会话级状态文档（Desk-A9 / #88，Nous#145 / C2 已落）

`snapshot.documents[]` 里 `kind == "pi.ext"` 的那份文档：**每会话每扩展一份，key =
扩展名，value = `{ version, state }` 全量值**（不是 delta —— delta 需要宿主可执行的
apply 函数，那是第二层解释器）。`history: "rewindable"`、`fork: "asOf"`。握手帧携带**已提交**
state；schema 不匹配走 `task_too_old` 同构拒绝，不静默降级。

强类型在 `crates/nous-engine/src/ext_doc.rs`（`ExtDoc` / `ExtState`）。三条硬规矩：

1. **全量值**：`state` 是引擎原文（`Value`），客户端**不解释业务含义** —— Desk 不把
   扩展 state / memo / checkpoint 的编辑面搬进来（Desk-A9 边界）。
2. **未知字段原样留着**（`extra`）；值不是对象时整份当未知保留，**不崩**。
3. **按名字取**：key 是扩展名（与 `pi.agent` 的按名选择同一套语义 —— #143 规则 6：
   存的名字比代码长寿，扩展卸载后只是「不再得到」，装回即恢复）。

**Desk 侧消费口**（判据 1/2/3）：协议版本判定**只在 `nousdesk/src/capability.rs`**
（`extension_protocol` / `extension_protocol_compatible` / `extension_rebuild_reason`），
清单字段从 `ExtItem.extra["protocol"]` 取（未知字段本来就在 `extra` 里，不为此改引擎类型）。
内核没声明 `agent.extensions.protocol` 时一律不判 —— 不猜兼容也不猜需重编。

> ⚠ **被上游阻塞**：`pi.ext` 的真实夹具还没拿到（空会话上 `GET /v1/documents/pi.ext`
> 为空；`51fa761b` 那份产物连 `agent` 块都没有）。强类型按 Nous#145 票体契约建，
> 等会跑扩展的引擎产物出现后补真夹具（同 `pi.inbox` 的做法）。

#### `pi.compaction`：压缩的观察面（Desk-A7 / #86，spec §8.7 / D2 #151 已落）

Desk 对压缩**只观察、不发起、不结算**。三样事实全在快照里（加法键）：

- **`live.compactions[]`**（数组，缺席 = 没有压缩在跑）：每一项
  `{ taskId, trigger (manual|threshold|overflow), blocking, attempt, retry? }`，
  `retry` 是 `{ at, error }`（下一次摘要尝试前的退避）。`blocking: true` =
  有一次生成在等它（阻塞阈值压缩：失败 = 生成失败，**不发请求**）。
- **`live.compactionFailure`**（对象，缺席 = 没有失败）：`{ taskId, trigger, error }`，
  **保留最近一次失败直到有一次压缩产出摘要**。阻塞失败时那条生成以
  `unanswered` + `model_error` + detail `Compaction failed: <error>` 结算 ——
  原文在提交上，Desk 不重写、不另起一条红条。
- **`entries` 里的 `pi.compaction` entry**：摘要。`kind = "pi.compaction"`，
  `head` 是第一条原样保留的 entry id（数字），`data.reason` 是触发器。
  entry 不可变、压缩**不删 entry**；按 entry id 界的读取在压缩前后不变。
  Desk 把它当**上下文事件**呈现（不是普通 assistant 回答）。

四条 Desk 侧纪律（判据）：

1. **快照整份替换**：进行中的运行与失败记录跟着快照换；`last_summary_entry`
   只增不减 —— 重放 / 迟到的旧帧不可能把已清的失败复活（旧结果不覆盖新切点）。
2. **失败清掉只发生在见过摘要之后**（快照 entries 窗口里的 `pi.compaction`，
   历史加载 `GET /v1/entries` 递进来的补刀）。
3. **取消与 stale 不由 Desk 区分**：两者都是「运行离场且无摘要」，引擎判定
   （切得最远者生效）；Desk 只呈现「没了」，不猜是哪一种。
4. **溢出 → 压缩 → 自动重试一次由引擎负责**：Desk 不把这串套进普通消息重试，
   不产生第二次尝试。

#### 未知事件：保留 type 与 payload，关键族触发权威重拉（Desk#79）

`crates/nous-engine/src/sse.rs` 的 `SseEvent::Other { type_name, payload }` 保留**原始
`type` 与整份 payload**（`nous_wire` 那边是「丢掉 type 的 `Unknown`」，我们不吃那一套：
丢掉 type 就再也没法按名字判定「这一条会不会改变关键状态」）。

判据 `SseEvent::resync_policy()`：

| 未知事件的 `type` | 处置 |
|---|---|
| 落在 `CRITICAL_FAMILIES` 前缀里（`run_` / `turn_` / `task_` / `submission` / `inbox` / `compaction` / `signal` / `gate` / `approval` / `reset` / `handoff` / `agent_` / `usage_` / `auto_retry` / `retry` / `deferred` / `tool_execution` / `nested` / `park` / `sleep` / `wake` / `queue`），或整名在 `CRITICAL_NAMES` 里（`abort` / `aborted` / `steer` / `followup` / `follow_up`） | **`Refetch`**：`Live::ingest_frame` 记一条 `ResyncRequest`，UI 重连拿新 `snapshot` |
| 其余（`typing_indicator` / 心跳 / 以后加的纯展示事件） | `Ignore`：记一行 `debug` 日志，不动状态 |

保守方向是明确的：**判不出来就重拉**。重拉一次 `snapshot` 的代价是几十 KB，猜错的代价是
界面说谎（永远停在「正在生成」或者「还没压缩」）。

重拉是**真的做**，不是只记一行日志：读流那只任务取走这条请求 → 主动结束当前流 → 外面那条
已有的重连循环连上去拿新 `snapshot`（`app.rs::start_stream`）。两条约束：
**不自己开第二条读循环**（两份读循环共用一个 `Live` 会把正文灌两遍），
**冷却 3 秒 + 同一条 `seq` 只认一次**（引擎若每次提交都发一条我们不认识的关键帧，
不冷却就是重连风暴）。闸门本身是纯状态机（`crates/nousdesk/src/resync.rs`）。
完整的重同步语义（重复帧 / 迟到事件 / seq 语义 / 性能预算）见下面「Desk-A11」一节。

### Desk-A11（#90）：重同步、重复帧与性能

**补丁流只有在「知道有没有缺帧」时才可应用。** 客户端侧的全部规则：

| 信号 | 处置 |
|---|---|
| 连接被关（含 `Lagged` 关流） | **唯一**的丢帧信号：不猜缺了哪帧，立即重连拿新 `snapshot` 整份替换 reducer 基线 |
| `seq` 跳号 | **不是丢帧**（一条提交可以产 0 帧／多帧）：照常应用增量，不许按 `seq + 1` 校验 |
| 同一份提交重放（逐字节相同的帧） | 按 durable id 锚去重（`sessionId` + `seq` + 事件类型 + 对象 id + 载荷指纹），一个字不再吃第二遍 |
| JSON 解析错误 | 断流重连（可重同步），日志与传输层分开记 —— 不保留已知不完整的状态 |
| 未知关键帧 | 权威重拉（上面那张表），触发的那次断流**立即**重连（不等退避） |

**去重锚（durable id）**：`messageId` / `entryId` / `submissionId` / `taskId` / `callId`；
流式中还没有 id 的消息靠 `seq` + 载荷指纹分帧。**快照不去重** —— 重连后一模一样的快照
也可能是真的（替换基线 + `run_settled` 这类通知从它算出来，丢了 composer 会卡在「停止」）。
去重窗口有界（2048 帧），内存封顶。

**迟到事件四隔离**：旧连接（信封 `sessionId` 对不上 → 整条丢）、旧会话（同上）、
旧 run（round 号，`Live::reset_round` +1）、旧 task（`task_failed` 的 taskId 既不是
run 的任务也不在活任务表里 → 整条丢，不许多一条后台失败账）。

**snapshot 与本地乐观气泡对账**：历史整份替换时，正在跑的轮子里未 durable 的乐观气泡
（`id=null`）不吞（`app.rs` 历史加载完成分支重插）；已 durable 的话引擎回包带真 id，
重插的永远是 null，不存在重复插入。

**16ms 合帧**：只合允许合的文本/输出增量；状态转换（`tool_execution_start` 等）在
ingest 时就归账，不等文本窗口。一个 token 一次 `cx.notify()` 仍是这一层最容易犯的错。
`entry_appended`（含 `pi.context-edit`，Desk-A6R2 / #94）也不进合帧窗口：一帧一次归账
（一次 POST = 一帧，不攒不合并）。

**性能账**（判据：60 秒工具持续输出下记录帧数/内存，没有每次全量重建）：
`Live::stats()` 记帧数 / 去重命中 / 工具卡内存，`app.rs` 每 60 秒打一行 `PERF` 日志；
工具卡正文超 256KB 封顶（截断可见，真相在 entry 里）；一轮工具卡超 128 张不再开新卡。

**只为选中会话开 SSE**（判据 10）：`stream_for == selected` 一条流；其余会话靠
`GET /v1/sessions` 低频轮询，不为 N 个会话开 N 条流。

**group commit（D6 #155）**：不改变逐提交 `seq` 与发布线序 —— 客户端只验发布顺序、
重连与无重复，`snapshotAsOf` / fork 的历史由引擎负责。

`message_update.changes[]` 里认不出来的 change 也是 `Change::Other { type_name, payload }`，
但它**不触发重拉**：正文/思考块的增量重拉也补不出来（真相在 entry 里，收尾的 `message_end` 会到）。

**合帧铁律**：`text_delta` 只改内存里的 `Map<contentIndex, String>`，16ms 定时器读一次再
`cx.notify()`。一个 token 一次 notify 会在 `Entity<T>` 不匹配报错之前，先把 CPU 烧穿。

### POST /v1/tasks/:id/signal

投一个 signal 给一条活任务（审批门、park 唤醒都走这一条；Nous#139 B2 落地，Desk#79 接）。

请求体 `{ signal, version?, key, value, schema? }` —— `version` 缺省 1，`schema` 给了就由引擎
校验 `value`（**客户端不校验**，那是业务规则）。

回包 `{ "result": <五值之一> }`，HTTP 状态码是结果的镜像：

| `result` | HTTP | 意思 |
|---|---|---|
| `delivered` | 200 | 值已落进任务的 memo |
| `duplicate` | 200 | 同一个 `(signal, key)` 同一版本已投过 —— 幂等命中，**不是失败** |
| `invalid` | 400 | 值不合 schema / 名字带 `/` / 版本非正 |
| `closed` | 409 | 任务已收场，不再收 signal |
| `not_found` | 404 | 没这条任务 |

- **`duplicate` 与 `delivered` 都算「值到了」**：幂等命中说明第一次到了。
- **`404` 不许当成功**（`坑.md` 98 的置顶就是这么坏的）。
- 只有 5xx / 429 / 网络错值得重发；`invalid` / `closed` / `not_found` 再发一次拿同一个答案。
- 门是 `capabilities.agent.features.signals`（Desk 的 `Feature::Signals`），**不是**
  `Sessions` 模块的 `enabled`：「Sessions 装着」不等于「signal 投得进」。

#### Desk-A3（#82）：待审批 / 待输入的**读取面**（我们依赖的字段）

`POST /v1/tasks/:id/signal` 是投递面；「现在有什么在等」只有快照一个来源。Desk 的
`crates/nousdesk/src/approval.rs` 只读这五处，**不扫任务文本、不扫命令猜危险**：

| 快照里的位置 | 我们读什么 | 说明 |
|---|---|---|
| `tasks[].state.signals[]` | `{signal, key}` | **唯一的待办来源**：一条等待键 = 一条 gate |
| `tasks[].state.until` | deadline（epoch ms） | `signals[].deadline` 在场时优先，两者都是引擎值 |
| `tasks[].state.checkpoint.phase` | `"call"` = 工具门（`beforeTool` 重跑现场） | `execute` 的工具是工具内部 park（B3），不是审批门 |
| `tasks[].kind` | `"pi.tool"` + 上面那条 = 工具门 | 非 `pi.tool` 的等待（如 `pi.generation` 睡在 signal 上）只是通用等待 |
| `signals[]` | `{signal, key, version?, deadline?, arrived}` | `arrived:true` = 值已到、任务还没消费 —— **不许再画成待批** |
| `live.tools[]` / `live.nestedTools[]` | `callId` / `name` / `taskId` / `arguments` | 按 `taskId` 关联到等待键；顶层槽的实参从任务 `input.arguments` 补（`live.rs::slot_to_run`） |

四条咬人的语义（2026-12-04 在 `nous-app-main` 的 faux `approval` 场景实测）：

- **同一个 `(signal, key)` 可能在 `signals[]` 里出现两条**：一条「还等着」（`arrived:false`）
  和一条「值已到、没消费」（`arrived:true`，任务 memo 里已经有值）。引擎的 faux 审批
  场景就是这样。**只要有一条说 `arrived:true`，这条等待键就是「已到」** —— 拿
  `find` 取第一条会把它画成「待批」，等于叫用户去答一个已经答过的门。
  过期（`expired`）的 key **不进** `signals[]`，只在任务 `memos` 里。
- **审批值域没有正式契约。** `capabilities.agent.features.approvals` 在部署引擎上是
  `false`；引擎自己的 faux 场景把答案落在 `pi.signal.app.approval/approve = {version:1,
  value:{allow:true}}`。所以 Desk 只在两处承认「这条能答」：等待键自带 `schema`
  （`signals[].schema`，走在 `extra` 里的加法键）或 `approvals == true`（审批形态
  `{allow: bool}`）。**两者都没有 = 只读诊断**（`decisions.md` 2026-12-04）。
- **`state.signals` 之外没有「待审批列表」端点。** 跨会话只有 `GET /v1/sessions` 的
  `busy`（= 最近一条非终态任务的 status：`sleeping` / `waiting` / `running` / `queued`）。
  它能说「这条会话在等外部输入」，**说不了「它在等审批」** —— 措辞不许升级。
- **`POST /v1/tasks/:id/signal` 没有 `requestId` 字段**：幂等锚是 `(signal, key, version)`
  这个三元组（重投同 key 同版本 → `duplicate`）。Desk 侧那一串 `gate-…` 只是本地关联 id
  （日志 / 界面把回执对回哪一次点击），别当引擎的锚说。
- **fail-closed 的诊断**：`beforeTool` 的 gate 熔断时引擎返回 `block("审批扩展不可用（扩展
  x 已熔断）…")`，工具结果带错误级诊断（`wire.md` 的码表里有 `gate_unavailable`；上游
  当前落的是 `blocked` + 那句固定前缀）。Desk 两条都认（码 + 前缀
  `crates/Pi/Durable/src/tasks/hooks.rs::APPROVAL_UNAVAILABLE`），呈现为只读拒绝，
  **没有「仍然执行」**。

### POST /v1/sessions/:id/pin

请求体 `{pinned, requestId}`，回执 `{id, pinned, changed, requestId, version}`。
`requestId` 必填（缺了 400，幂等锚）；**重放同一个 `requestId` 回的是第一次的回执** ——
`version` 不涨说明没落第二条提交，但 `changed` 还是那一次的值（不是 false）。
会话不存在 → 404：客户端不许把它当成功（`坑.md` 98/99，`check-desk.sh` 的 `pin.missing.404` 钉着）。

### POST /v1/sessions/:id/abort

返回 `{ status: "aborted" }`。当前这轮生成停下。

**Desk-A5（#84）摸清的 durable 语义**（Nous main 源码 + 真产物探针，2026-12-04）：

- **回执不是终态证据**。`abort` 只在 durable 侧提交 `abortRequested` 标记 +
  终态 entry（`pi.assistant`，`reason: "user_cancel"`，`stopReason: "aborted"`，
  正文 = 已落库的半截回答并清掉 `pi.live.generation`）+ 把未收敛 submission 结算成
  `unanswered` / `user_cancel`。慢 afterTool / afterRun 会延长真实停止时间 ——
  **只有 run / task 的 durable 终态（快照 `live.run` 缺席、任务离场）才写「已停止」**。
- **409 = 那一刻没有活任务**（引擎直读任务表：`tasks` 空且无 queued/placed 的
  input submission）。它是 durable 证据（没有活工作可停），不是失败；重发拿同一个
  答案。注意竞态：`session.cancellation.cancel()` 先于检查落锤 —— 409 回来时
  在飞的那一轮可能**已经被取消**（实测：task_failed「Request was aborted」随后到）。
  所以 409 与 200 都只推进到「等证据」，不宣称成功。
- **幂等**：已有终态 entry 时重放回第一次的回执（逐字节相等），不报错。
- **撤回排队输入**：会话级 abort 撤回 `onAbort != keep` 的排队项（inbox 数组
  里消失），`keep` 的留着下一轮答 —— Desk 凭 submission 的 `unanswered` +
  `user_cancel` 撤乐观气泡，不凭正文匹配。
- **范围由引擎回答**：普通 abort 打会话里所有活任务（含 run.afterRun 列的）；
  显式后台任务 abort 是另一个动作（`backgroundTasks.abort` 声明，Nous main
  现为 `false`，端点还没有 —— Desk 侧查询已备，入口等引擎接线）。

### POST /v1/sessions/:id/config

逐键覆盖会话配置。**Desk-A7（#86）新增依赖：`compaction` 键**（会话自己的压缩
设置，spec §8.7 / D2 #151；`capabilities.agent.features.compaction.configure == true`
才写，真引擎已通）：

```
{ enabled?, reserveTokens?, keepRecentTokens?, backgroundTokens?,
  modelOverrides?: { "provider/modelId": { enabled?, reserveTokens?, keepRecentTokens?, backgroundTokens? } } }
```

- **整值替换，不是逐键合并**（真引擎验过：第二次只发 `modelOverrides` 时，上一份的
  `enabled` / `reserveTokens` 整块消失）。改一项就把上一次回包的生效值整个带上。
- **回包是生效值**（`{ id, compaction: {…} }`）：四层取值（会话 modelOverrides →
  全局 modelOverrides → 会话字段 → 全局设置；同层会话胜全局，例外是会话
  `enabled:false` 胜过全局 override）全由引擎算，Desk 只展示生效值、不重写规则。
- **校验全在引擎**：`reserveTokens` / `keepRecentTokens` / `backgroundTokens` 必须
  非负整数，给小数 / 负数整份 patch 按 400 拒（Desk 不预校验、不猜）。
- **没有全局设置端点**（真引擎 `/v1/_routes` 复核：只有 `:id/config` 一条）——
  设置页全局区块按「无端点」灰掉，不假装已保存。
- 换模型后阈值变化只从引擎读（modelOverrides 按 `"provider/modelId"` 精确匹配，
  32k 与 1M 窗口不共用一套数）。

### GET /v1/device

`{ self, origin, node, startedAt, model, faux, data, catalog, available }`。

我们依赖：`model`（默认模型）+ `faux`（假 provider 标志，本地验流式时用）。About 面板显示引擎版本用 `node`。

### GET /v1/selection · POST /v1/selection

`{ id }` 或 `{ id: null }` —— 「现在盯着哪个对话」。桌面端三栏同屏时，左栏高亮当前会话就用它，
**别为左栏开 N 条 SSE**。SSE 只连当前会话，其余靠 `GET /v1/sessions` 低频轮询。

### GET /v1/unread

每条会话的未读数，**平铺的 map**，一个会话一个键（**没有 `items` 包一层**）：

```
{ "14": { unread: 3, readAt: 1794212000000 }, "2": { unread: 0, readAt: null }, ... }
```

我们依赖：`unread` `readAt`。

- `unread` 是引擎按「EntryId 水位之后还有几条」数好的，**客户端不自己数**
  （条数会被 fork / compaction 弄错，水位不会）。
- `readAt` 是上次标已读的时刻（epoch ms），可能为 `null` —— 那是引擎种的水位，
  `null` 不是「读到过」，只是一个还没被 `POST /v1/read/:id` 推进过的水位。
- 覆盖**所有**会话；没有水位的会话给 `{ unread: 0, readAt: null }`。
- 跟 `GET /v1/sessions` **一起拉**（同一帧并发），别一会拉一个。

### POST /v1/read/:id

把这条会话标成读到最新，body 空。回 `{ id, readAt, unread: 0 }`。

- 不存在的会话 → 404；只有 `POST`，别的动词 → 405。
- 打开会话时打它；水位只进不退（引擎那边钉住了）。
- **别自己推水位**，也别把「已读」写本地就完事 —— 引擎才是水位的事实源，重装客户端不该丢未读。

### POST /v1/sessions/:id/fork

body `{ entryId?, name? }`。`entryId` 省略 = **从最后一条分叉**。回 201 `{ id, at }`，
`id` 是新会话，`at` 是在父会话的哪条 entry 上分的叉。

- 分出来的会话在列表里带 `parent: {id, at}`。
- 名字不给就沿用引擎的默认名（「对话 44」这种），要区分就自己带 `name`。

### POST /v1/sessions/:id/rename

body `{"name":"…"}`。回 200 `{"id":514,"name":"新的名字"}`。

- **名字是引擎说了算的**：它 trim（`"  改过的名字  "` → `"改过的名字"`），trim 完是空
  就 400 `{"error":"name 是空的"}`。回包里的 `name` 才是生效值，客户端拿它覆盖本地。
- 空名字不能靠「发个空串试试」来判 —— 前端提交前就拦住，不然白跑一趟还弹一句错。
- 改名**没有回执的时间字段**：回包里只有 `{id, name}`，客户端就地改本地那一行的 `name`
  即可（`updatedAt` 该不该跟着动没验过，别在这里编）。

### 会话归档：`archive` / `purge` / 归档库 / `restore`

**这一版引擎起有**：内核 2026-11-10 起（ADR 0001）；客户端 v0.4.0 起接。
归档 = 把会话复印进 `data/archives/gen-YYYYMMDD.sqlite` + 写墓碑，**不是删**；
撕原件 = 真删（活库那行 + 那份复印件）。四个方法在 `crates/nous-engine` 里都有
（`archive` / `purge` / `archive_list` / `restore`），UI 层一行 HTTP 都不碰。

#### POST /v1/sessions/:id/archive

body 空。回 200 `{"gen":"20261113","ids":[699],"rows":17}`。

- `gen` 是 8 位 `YYYYMMDD`，`rows` 是复印进去的条数。**客户端不读回包**（`Value` 收着），
  刷新靠重拉 `/v1/sessions` 和 `/v1/archive` —— 别拿回包自己改本地列表。
- 归档后 `/v1/sessions` **默认不返回**该会话（那一行自己消失）；`?archived=1` 才给全量，
  每条带 `archived` 墓碑。「归档后行消失」只有这一个来源，客户端不许自己滤。
- 失败：忙 / 分支里还有活后代 → 409 `{error}`，正文会列出活分支。原样显示，别改写。

#### POST /v1/sessions/:id/purge

body 空。回 200 `{"purged":[699],"gen":"20261113","rows":6}`。**真删**，不可撤销。

- **必须先归档**；会话闲置、分支里没有活后代也是引擎的前置条件。不满足返回 409 / 400，
  形状还是 `{error}`，照原文显示。

#### GET /v1/archive

回 `{"gens":[{"gen":"YYYYMMDD","items":[…]}]}`，一个 `gen` = 一份 `gen-YYYYMMDD.sqlite`，
组标题就写 `11月10日 · gen-20261110.sqlite`。item 形状：

```
{ id, parent: {id, at} | null, entries: number, last: {id, kind, text} | null,
  name, archived: null | {at, gen, purged}, live: bool }
```

我们依赖：`id` `name` `archived` `live` `parent` `entries` `last`。

- `archived` 为 `null` ⇔ **没有墓碑**（捞回之后被抹掉）；有对象才谈「归档过 / 撕过」。
- `live` 是「活库里这行还在」，**引擎算好的**，客户端不推。
- 四态判据（客户端依赖它，照面板页 `mcfpqm` 的 `stateOf`；四态在真引擎上都实测出现过）：

| 判据（按顺序判） | 态 | 界面 | 给什么动作 |
|---|---|---|---|
| `archived.purged` | 已销毁 | 「已销毁」 | 打捞 |
| `live && archived` | 原件在 | 「原件在」 | 撕原件 |
| `live && !archived` | 已捞回 | 「已捞回」 | 无 |
| 其余 | 无墓碑 | 「无墓碑」 | 打捞 |

`purged` 必须**先判**：已销毁那条 `live` 也是 false 且 `archived` 也在，顺序反了会推成「无墓碑」。
四态**只看 item 自己**，别拿「id 在不在主列表里」当判据 —— 两份判据一定会分叉。

#### POST /v1/archive/:id/restore

body `{"gen":"YYYYMMDD"}`（哪一份复印件，取自 `GET /v1/archive`）。
回 200 `{"restored":[699],"gen":"20261113","rows":17}`。

- 捞回来之后 `/v1/sessions` 里那条**真的回来了**；`/v1/archive` 里它的 `archived` 变 `null`、
  `live` 仍是 true（「已捞回」）。
- **对「原件还在」（`here`）的会话返回 500，不是 409**：
  `{"error":"会话 699 已经在活库里 —— 不用捞"}`。所以 UI 只在「已销毁 / 无墓碑」上给「打捞」——
  这个约束是引擎强制的，不是产品挑的。
- 四个动作的回包都是同一形状 `{<动作过去分词>: [ids], gen, rows}`，客户端一律不读。

### GET /v1/presets/:section

模板（通讯录）那一页的数据。**段（section）不是只有一个**：同一个私仓按段放，
`Session-Template`（会话模板）和 `Ultimate-Template`（终极模板）各自一套端点、一套数据、
**一套类别词表**（`categories.json` 住在段目录里）。

返回 `{ section, title, repo, presets: [...], archived, categories, ... }`。

每条 preset：

```
{ name, summary, description, category, spec, specError, tracked, dir, resolved }
```

我们依赖：`name` `summary` `category` `spec` `specError` `tracked` `resolved`
\+ 顶层的 `categories` `repo`。

- `categories` 是**这一段的全部类别路径**，引擎已排好序（父在子前、逐段 `localeCompare('zh-CN')`），
  里面**包含零计数的类别**（词表里先建好、还没挂东西的）—— 客户端不许滤掉。
- `category` 是字符串数组，`/` 表示层级：`写作/周报` 自动蕴含父级 `写作`。一条可以挂多个。
- `repo` 是**这一段的**仓状态 `{ head, dirty, ahead, behind, error }`；`dirty` 按段算，
  `ahead`/`behind` 是整仓的。`head` 可能是 `null`（仓读不了）—— 别拿它当字符串硬切。
- `specError` → 这条自己写坏了，红。
- `resolved.*.state === "invalid"` → 引用失效，现在开不了。
- `tracked === false` → 盘上有、仓里没。
- **能否启动的判据全是引擎算好的**，客户端不自己拼规则。加了规则就等于可以跟引擎吵起来。
  （唯一客户端自己算的是**类别计数**：引擎不给，算法是「含后代 + 同一条预设按路径去重」。
  那是派生量，不是第二份事实源。）
- 能开的行：`POST /v1/sessions { preset: "Session-Template/<name>", name }`，`name` 带时间。

#### 终极模板那一段是另一种东西（`spec` 里长这样）

```
{ v, name, summary, description, category, trigger, params, session, enabled }
```

- `trigger` 是触发器名字，`params` 是它的参数（对象：字符串 / 数字 / 布尔）。
- `session` 指向 `Session-Template` 段里的一条会话模板。
- **这一段现在只读**：`enabled` 怎么切、`trigger` 用哪个端点启用，协议都还没定。
  桌面端只显示（`⚡ trigger` / `→ session`），点它什么也不发生。要动它先定端点。

#### POST /v1/presets/:section/rename

改一条模板的名字。body `{ name, to }`。

名字 = 目录名 = 主键（形状校验要求 `preset.json` 里的 `name` **等于**目录名），所以
**一次改名引擎同时动三处**，客户端一件都不许自己动手：

1. 目录 —— `git mv`，git 认得出是改名（历史不断）；未发布的（盘上有、HEAD 里没）退回直接搬。
2. 清单里的 `name`。
3. **引用了它的终极模板的 `session`** —— `ultimate.json` 的 `session` 是**名字字符串**，
   不改的话那条终极模板立刻是「会话模板不在 Session-Template 里」，而改名的人不知道去哪修。

回包 `{ ok, commit, pushed, name, to, refs }`，`refs` 是**被动到的终极模板名**（连带改的）。
界面要把 `refs` 说出来 —— 改名顺手动了别人的东西，不说一声就是偷偷改。

- 只有 POST；`to` 走和新建同一套名字规则（`400`）、目标已存在 `409`、源不存在 `404`。
#### GET / POST /v1/presets/:section/order

手动排序。**全局一份**（所有类别共用一套顺序），跟通讯录一样。

`order.json` 住在段目录里，`{ v: 1, order: ["第一条", "第二条", …] }`。

- **它不能写进 `preset.json`**：`PRESET_KEYS` / `ULTIMATE_KEYS` 是白名单，多一个键就报
  「不认识这个键」—— 而它们报得对（拼错的键等于那条设置静默没生效）。
- 是**文件不是目录**：`scan` 和仓里的 `index.mjs` 都只认目录，不会把它当成一条模板。
- `GET` 回 `{ order: [...] }`；`POST` 收 `{ order: [...] }` —— **完整顺序**，不是「谁挪到
  谁前面」。一次落盘、一次提交，服务端不重放移动。
- 回包的 `order` 是**盘上真正存下来的那份**（服务端会把盘上已经不存在的名字滤掉）。
- `GET /presets/:section` 的 `presets[]` **已经按它排好** —— 客户端别自己再排一遍。
  表里没有的条目排在后面、按名字（新模板位置稳定，不会每次刷新换一处）。
- 读不到 / 读坏的 `order.json` 一律当「没有顺序」：排序挂了不该让整段打不开。

- **索引不跟着这次提交走**：`regenIndex` 会把「新建了还没发布」的条目也扫进 `index.json`，
  一起提交就成了「仓说我有它、实际推不上去」。留成 `M index.json`，下次发布收。

---

### GET /v1/models

`{ default: {provider, modelId} | null, items: [...] }`。`items[]` 每条：

```
{ provider, modelId, name, thinkingLevels: string[], contextWindow, maxTokens }
```

- `default` 是**盘上那只眼当前指着的**模型，不是我们的默认值。
- `thinkingLevels` 从少想到多（`off` … `max`），**每个模型不一样**。换模型必须按新模型的表
  重新夹档位（`off` 一定要在表里，没有就退成 `off`）。
- 242 个模型是常态 —— 模型那一列必须能滚，别想着一次画完。

### GET /v1/skills

`{ root, categories: string[], repo, skills: [...] }`。技能那条：

```
{ name, path, description, dir, file, hidden, category: string[], tracked, load: { state },
  upstream: string | null }
```

- **只列 `load.state == "ok" && !hidden`**。`hidden` 是 `disable-model-invocation`，
  勾上也不会动；`state != ok` 的加载不出来。
- `tracked` 是**三态，不是布尔**：`null` = 引擎不查 git（Nous#71 起恒 `null`，
  Nous 自己的 `wire.md` 写的是「可空，当前不提供」）。`null` ≠ `false`，别拿它数「待发布」。
  客户端的 `Skill.tracked` 因此是 `Option<bool>`；写成 `bool` 会让一个 `null` 把整份清单打回 200 报错。
- `categories` 只是词表，和技能身上挂的 `category` 取并集才是栏里该有的那些。
- `upstream`（内核 0.1.44 起）= 这条技能从上游导进来时写下的脚标
  `"<源>/<仓内路径>@<sha>"`，来自它自己的 `nous.json`。`null` = 自建 / 老内核不发这个字段 /
  清单读坏了 —— 三种在界面上要做的事一样（不挂 chip、kv 写「—」），所以合成一个 `null`。
  列表行靠它挂 chip，**不必**为每一行再打一次 `nous.json`。

### 上游追踪（只挂 `skills`）

15 条，全在 `/v1/repos/skills/`：

```
GET  /sources                      订阅表 { v, sources[] }
POST /sources                      整份替换（不是增量合并 —— 客户端必须给全表）
GET  /upstream                     概览：每源三版本 + newer/drift + bytes/entries（只读盘，不联网）
POST /upstream/refresh             拉镜像（clone --depth=1 + 只检出含 SKILL.md 的目录）
POST /upstream/pin                 认这一版（日常唯一写 version 的入口）
POST /upstream/check               问远端 HEAD（只写检查缓存）
POST /upstream/sync                refresh + pin（一步两件事，所以要显式按钮）
GET  /upstream/tree?name=&path=    镜像里的清单 { items: [{ path, sha, mode, size }] }
GET  /upstream/file?name=&path=    单文件正文 { path, text }
GET  /upstream/files?name=&path=   逐文件三态 { files: [{ path, state, size }] }   ← 注意是 files
POST /upstream/copy                抄一次（写 copiedFrom，不写脚标）
POST /upstream/adopt               导入并追踪（写 nous.json 的 upstream 脚标）
POST /upstream/purge               删镜像目录（**不动 sources.json、不动已导入技能**）
                                   body { name } → { ok, name, removed, bytes }；
                                   源不在订阅表 = 404；重复 purge = removed:false（幂等）
POST /upstream/preview             **订之前先看货** { url, branch?, prefix? }
                                   → { url, branch, head, prefix, entries, bytes, homes[] }
                                   不订阅、不写 sources.json、不留镜像
GET  /upstream/states              **逐条**状态 { skills: [{ name, source, path, local, remote }] }
                                   local  = same|drift|unknown（本地 vs 镜像）
                                   remote = same|changed|unknown|orphan（本地 vs 远端最新，读 check 缓存）
                                   orphan = 脚标指向的源已不在 sources.json（Nous#100）；
                                            这条技能照常出现在 skills[] 里，不静默蒸发
GET  /upstream/avatar?owner=       订阅源头像（Desk#30）：内核代理 + 缓存，回 image/png 字节流。
                                   客户端只搬字节不解协议；解不动 / 取不到 → 首字母方块（不弹窗）。
                                   `sources.json` 每行可多一个可选 `avatar` 键（内核写入，
                                   缓存路径或 owner 名）—— 老客户端忽略，客户端取图仍走本端点
```

### 订阅源头像（Desk#30）

取图只有一条腿：`GET /v1/repos/skills/upstream/avatar?owner=<owner>`（内核代理，
有缓存回缓存，没有才去 GitHub，固定模板防 SSRF）。客户端**不直连 GitHub**。
owner 从订阅的 url（http/https）第一段推导；ssh 内网仓 / 裸路径 → 不发请求、
首字母方块。`avatar` 可选键只透传不解释。

### 协议判定（内核 #105，Desk#35）

`GET /upstream` 的 `sources[]` 每行带 `license`（**每行显式**：老数据没判过 =
`null`，判过没文件 = `"none"`）+ 有文件时的 `license_file`。客户端只在 adopt
确认层用它显一行：认出的协议 → `协议 MIT · 声明已随包拷入（LICENSE.upstream）`；
`custom` → `有协议声明（非标准）`；`"none"` → 黄字 `上游无 LICENSE · 再分发前自行确认`。
字段缺失 / `null` → 那行不显示，不猜。值域：MIT / Apache-2.0 / GPL-3.0 /
GPL-2.0 / LGPL-3.0 / LGPL-2.1 / AGPL-3.0 / MPL-2.0 / BSD-3-Clause /
BSD-2-Clause / custom / none（内核 refresh 时扫 HEAD 根树的协议文件头 8KB 判定）。
`adopt` 在 `license != "none"` 且有文件时把声明逐字节拷成技能目录旁的
`LICENSE.upstream`（不进 nous.json、不进文件清单）。

### 版本管理（内核 #104，Desk#34）

钉的锚永远是 commit（`cur_sha` / 老字段 `pinned`），tag 只是门面。三个读口、一个写口：

```
GET  /upstream                     每源带 cur / cur_sha / latest / latest_sha / behind / tag_orphan
GET  …/upstream/:id/tags           { mirror, mirror_head, tags: [{ t, sha, date }] }  只读镜像、不联网
GET  …/upstream/:id/check          { latest, latest_sha, behind, checked_at, unreachable? }  只查不拉
POST …/upstream/pin                { name, pin?|commit?, tag?, requestId? }
GET  …/upstream/diff?name=&from=&to=  两个版本之间的文件级增删改（只读镜像、不出网）
```

- `cur` 是钉的 tag（无 → `null`），`cur_sha` 是钉的 commit；`latest` / `latest_sha`
  是镜像 tag 清单里最新的一条（只读盘、不联网，没 tag / 没镜像 → `null`）；`behind`
  = 认的这一版后面还有几个 tag（0 = 最新或算不出来）；`tag_orphan` = 钉的 tag 已不在
  上游清单里（上游删了 / 改名，锚还在）。**缺键一律当「没有」**，不猜。
- `tags` 回空数组 + `mirror:"missing"|"ready"` 是正常情况（无 tag 仓 / 没拉过镜像），
  不是错误：胶囊退化成 commit 短哈希、选择器换成提交历史。
- `check` 出网失败 → **200** `{ latest: null, …, unreachable: true }` —— 只是没问到，
  客户端**静默**（死链口径归 #102 / Desk#31，这条腿不抢）。
- `pin` 的 `tag` 可选但必须在镜像 tag 清单里且指向这一版，否则 **400**，回包带
  `{ tag, tags: [{ t, sha, date }] }` —— 确认层就地展示这份清单，不另开端点。
  回执 `{ ok, name, commit, pin, tag, version, checked_out, requestId }`：同一
  `requestId` 重放回第一次的回执、`version` 不涨。
- 切版本会把镜像 **checkout 到目标 commit**，回包后重读 `GET /upstream` 刷新该行的
  `cur / cur_sha / behind`；**已导入技能不重拉**（它们没动）。
- 「跳过此版」是 Desk 本地状态（`~/.config/nousdesk/upstream-skip.json`），不进内核。

### 版本之间的 diff（内核 #125，Desk#75）

切版本确认层的摘要与「看完整 diff」只吃这一条。`from` / `to` 都是**镜像里真实存在的 ref**
（tag / 短 sha / 完整 sha / 分支名），`to` 缺省 = 镜像当前 HEAD。**纯只读、不出网**。

```
{ name, from: {ref, sha}, to: {ref, sha},
  summary: { files, added, deleted },
  files: [{ path, state, added?, deleted?, binary?, from_path? }],
  truncated: false }
```

- `state ∈ added|deleted|modified|renamed`；`renamed` 带 `from_path`。
- 二进制文件 `binary: true` 且**没有** `added` / `deleted`（`git --numstat` 的 `-`）——
  客户端把缺键显示成「二进制」，**不编成 0**。
- 文件条目 > 500 时内核截到 500 并 `truncated: true`；`summary.files` 仍是总数 ——
  摘要用总数、清单只用前 500，两个数不许互相替代。
- 镜像不存在 → **404**（先 refresh）；`from` / `to` 解析不出来 → **400 + 原因**；`from == to`
  → 空数组 + 全 0，**200 不是错误**。
- 老引擎没有这条端点（404）：确认层摘要退化成一行小字（`版本差异算不出来：…`），
  **不挡「切过去」** —— 切版本本身不需要 diff 成功。

### 死链（内核 #102，Desk#31）

`GET /upstream` 的 `sources[]` 多两个键 —— **老内核不回就是没死**，客户端不猜：

```json
{ "dead": true, "dead_reason": "repo-gone" }
```

- `dead_reason` 是封闭枚举：`repo-gone`（404 / 仓删了 / 改私有）、`auth-failed`（401/403 /
  ssh 拒认，一次就判）、`unreachable`（超时 / DNS / 连不上，**连续 3 次**才判）、
  `moved`。客户端按字符串透传，认不出的只显示「上游失联」，不编具体原因。
- 镜像还在也照常 `mirror:"ready"` —— 死的是「远端更新」，不是库存（`tree` / `adopt`
  照旧能走）。
- 逐源错误 `errors[]` 的键是 `source`（老文档写的 `name` 也认），#102 起带
  `kind`（同上枚举，可选）。
- 死链源下已导入技能的 `states.remote` 一律 `unknown`（不知道远端是哪版了，**不许**
  拿上次 check 缓存冒充 `same`）。

### 换地址为什么还要 purge

镜像是 `clone` 时记住 `origin` 的；只改 `sources.json` 的 url，`refresh` 仍会 fetch
旧地址。所以「换地址」的顺序是：写表 → `check` 新地址（不通就不动旧镜像）→
`purge` 旧镜像 → 用户再 `refresh` 按新地址重新 clone（`坑.md` 2026-12-04）。

`preview` 只认 `http(s)://` / `ssh://` / `git://` / `git@host:` 的地址 —— 它会真的执行
`git clone`，放开本地路径等于开一个任意目录读取口子（内核里就是这条判断）。

### GET /v1/prompts

`{ default: string | null, categories: string[], prompts: [...] }`。模板那条至少有
`{ name, description?, category?, load: { state } }`。

- `tracked` 同技能：可空，`null` = 不提供（`Prompt.tracked` 是 `Option<bool>`）。

- 和技能不是一回事：**模板是单值**（每轮都带的那份规则），技能是集合。所以列表里
  模板用单选框、技能用复选框 —— 形状本身在说能选几个。
- 仓库 `settings.json` 的默认值只用来**预勾**，选不选仍然是人的事。

### GET /v1/machines

`{ at, machines: [{ name, user, port, ips: [{addr,label}], addr, note, tags }] }`。

- 没有 `machine` 字段 = **本机**。名字要和创建请求里的 `machine` 对得上。

### GET /v1/fs/dirs?path=

`{ path, dirs: [{ name, path }] }`。**列的是 qrd3wh 那台机器上的目录。**

- 不带 `path` = 引擎给的起点（board 的 map 根）；`path: ""` 是起点，不是「没有路径」。
- 浏览发生在引擎进程里：引擎以后跑在远程机器上，这一页一行都不用改。

### POST /v1/sessions —— 建会话的完整 body

```jsonc
{
  "name": "…",                        // 可省，省了引擎给「对话 N」
  "model": {"provider":"…","modelId":"…"},
  "thinkingLevel": "off|minimal|low|medium|high|xhigh|max",
  "skills": ["code-review", "…"],     // 可省 = 不挂
  "template": "审查一段改动" | null,   // **总是发**：null 是「明确不要」
  "extensions": ["…"],                // **只能加，不能减**：见下面那条 ⚠
  "cwd": "/opt/Nous/content/new1/map",
  "machine": "j1900"                  // 缺省 = 本机
}
```

- 这几个键是 **camelCase**（`thinkingLevel` / `cwd` / `machine`）。写成 snake_case
  不会报错，只会**悄悄不生效** —— `crates/nous-engine/tests/parse.rs` 里有条测试钉着它。
- `template` 省掉 ≠ 不要：省掉服务端会用仓库默认值，于是「我明明点了无模板又给我塞回来」。
- 201 回来带 `missing` / `missingExtensions` / `missingTemplates`：引擎那边找不到的东西，
  客户端要如实说，别当成功。
- 建完再 `POST /v1/selection { id }` 把盘上那只眼切过去（切不过去不该把会话判死）。

- ⚠ **`extensions` 只能加，不能减**（2026-11-16 实测，不是推断）：内核
  `createConversation` 的 `settings.extensions` 无条件带
  `coding-tools + nous + skills + prompts`，请求里的 `extensions` 只用来**额外 add**。
  所以 `[]` 不是「一个都不要」而是「就用默认四个」，勾掉核心三条也不生效。
  只有**勾上非核心扩展**真会生效；`missingExtensions` 会如实点名找不到的 id。
  **别把空数组当「清空」写进文档或 UI** —— 桌面端 `ExtKind::Core` 那几行能取消勾选是
  一个「界面说能做、引擎做不到」的假动作，详见 `decisions.md` 那条。
  反悔点（要真支持减）：改 qrd3wh 的 `settings.extensions`，让它按请求清单来；
  改完回来把这句话和上面那段 body 注释一起改掉。

- **「复制设置」抄不了扩展**：`GET /v1/sessions` 的每一项里**没有**这条会话生效的扩展清单
  （只有建会话的 201 响应 `CreatedSession.extensions` 才有）。所以复制时只能省掉
  `extensions` 这个键 = 引擎给默认（全开），跟原来那条可能不一样。要补上得先让会话对象带上它。


## 多库 / 库维度路由（Desk#106，引擎 Nous#177·#175）

一个引擎进程里开着多份物理库，库 id（`default`、`work`…）是路由 / SSE / 客户端状态的
唯一身份。Desk 的库 id 是**显式客户端状态**（`Desktop.db`），不从响应猜。

### scoped 路由：`/v1/databases/:db/*`

会话语义那批端点各有一份库维度落点；旧路径是 `default` 的**薄别名**，引擎钉住
**逐字节等价**（同一请求打 `/v1/sessions` 与 `/v1/databases/default/sessions`，响应相等）。
Desk **不做双写**：一个请求只打一条路径。**`default` 走旧别名**（老引擎没有 scoped 路由；
等价性由引擎保证），非 `default` 才显式 scoped。

我们用到的家族（`crates/nous-engine/src/scope.rs` 的 `SCOPED_FAMILIES`，照引擎
`plugins::per_db_routing_routes()` 抄）：

```
sessions（含 :id/entries|events|messages|abort|fork|rename|pin|config|purge|archive|context/exclusions）
tasks/:id/signal · unread · origins · read/:id · selection · search
resources* · stats/* · archive、archive/:id/restore · triggers* · trigger-projects*
```

- **全局件不按库乘**：`device` / `capabilities` / `models` / `default` / `elements` /
  `presets` / `repos` / `combos` / `extensions` / `modules` / `plugins` / `machines` / `fs`。
  带库打它们只会 404，客户端即使挂着 scoped 客户端也**不前缀**。
- **`_routes` 里没有 scoped 路由**：引擎明说它们「不进端点集」（`plugins.rs`）。
  所以 `routes.json` 夹具、`dead_paths` 账本、`capability` 漂移清单都不该出现它们；
  Desk 的 scoped 形状由 canonical 模板派生（`scope::scoped_template`），不手写第二张表。
- **幂等锚按库**：`requestId` 的幂等表在**每库的 durable** 里。所以一条锚只在它
  入队的那一库有意义 —— `(db, requestId)` 才是一对。发件箱条目存 `db`（#105），
  补发按条目自己的库路由（#106）。

### `:db` 负向形状

- 库**不在清单**（或 id 不合法）→ `404 {"error": …}`（与现有 404 同形）；
- 库在清单里、但**还没打开 / 不可用**（刚建完要重启、迁移中）→ `503 {"error": …}`，
  绝不用空会话 / 空统计冒充。

客户端**只透传 status**，不把 503 折叠成 404：404 是「问错了」（`retryable()==false`），
503 是「等会儿再来」（`retryable()==true`，退避预算用完才进发件箱）。库 id 不合法
（引擎只允许小写字母 / 数字 / `-` / `_`、不得以 `.` 开头）在发请求**之前**就回 400：
`Url::join` 会把 `..` 折段，不能靠 encode 兜底。

### SSE 按库

`Hub` 每库一份：`/v1/databases/:db/sessions/:id/events` 只订阅该库的通道，库 A 的
订阅者收不到库 B 的帧。`Lagged` 语义不变（服务端关流 → 客户端重连拿新 `snapshot`，
**替换基线，绝不 continue**）。Desk 的流身份是 `(库, 会话)`：切库 = 断旧流 + 连新流，
`Live` / `Link` 也换新的一份。

### `GET /v1/capabilities` 的 `databases` 位（Desk#107 消费，本票只读不判）

加法键，老客户端忽略：

```json
"databases": {
  "list":   { "enabled": true },
  "create": { "enabled": true },
  "rename": { "enabled": true },
  "delete": { "enabled": true }
}
```

`enabled:false` 时带 `"reason"`（本进程没装配库清单引擎）；`true` 不带。四门各管一件事。
Desk **只消费这一块**，不从 `/v1/databases*` 的 404 反推能不能建库（#107 的边界）。

## 引擎改了会怎么坏（按我们依赖的字段）

| 引擎改动 | 我们会怎样 |
|---|---|
| 删 `busy` / 换成布尔 | 列表忙闲角标消失或全红 |
| 删 `last` / 换形状 | 列表预览空了 |
| `parent` 语义变 | fork 过滤逻辑失效 |
| 删 `updatedAt` / 单位换成秒 | 列表时间全空，或者每条都显示成 1970 |
| `categories` 里把零计数的类别滤掉 | 通讯录里「建了但还没挂东西」的类别消失 |
| `POST .../categories` 的 `add` 不再幂等（改成重名 409） | 「新建类别」会在本地拦重名那道之后仍可能撞红，文案要说引擎原话 |
| `category` 的 `/` 改成另一种分隔符 | 层级树断成一层，父级筛选丢失整枝 |
| `repo` 整块没了 / `head` 变必填 | 段脚注显示「仓状态未知」，最坏是解析失败 |
| 终极模板的 `trigger` / `session` 改名 | 那一段的 chip 没了（只是少显示，不报错） |
| `/v1/unread` 改回 `{items:[]}` / 改成数组 | 未读角标全灭（形状对不上） |
| `unread` 改成客户端自己数 | 水位退化成条数，fork 之后未读数永久错位 |
| `POST /v1/read/:id` 语义变（不再推到最新） | 未读点了不消，或者一次点掉不该消的 |
| SSE 事件改名 / `changes[]` 换结构 | 气泡不更新，流式死掉，症状是「能发出去但一个字不出来」 |
| `requestId` 幂等被去掉 | 重发会答两遍 |
| `/v1/selection` 语义变 | 三栏高亮错位 |
| `archive` 不再从 `/v1/sessions` 藏掉 | 归档后那一行不消失，看着像没成功（我们不在本地滤） |
| `archived` 墓碑字段没了 / 恒为 `null` | 四态全退化成「无墓碑」，「原件在」和「已销毁」都认不出来 |
| `archived.purged` 改名 / 换语义 | 撕过的显示成「原件在」，会让人重复撕 |
| `live` 没了 / 恒为 true | 「已捞回」和「无墓碑」颠倒，该给「打捞」的不给 |
| `restore` 收 `gen` 改成收别的 | 打捞 400，归档库页点了没反应 |
| 模块全名改名（`elements` → `Element_Core`、`Element_Models` → `Models`…） | 那个入口整块灰掉、点了没反应（`Gate::Unknown`），端点却全 200 —— Desk 只认 `Feature::module_name()` + `module_aliases()` |
| `/v1/modules/updates` 没了（老引擎 404） | 版本徽标与「检查更新」整块不出现，页面与今天一模一样 |
| `modules[].latest` 改成 `outdated` 之类的状态位 | 客户端不读状态位，徽标全灭 —— 对照要的是两列事实，不是结论 |
| `currentSource` 丢了 / 恒为 `module` | 没有自报版本的模块会被拿来比，挂**假**的「有新版」 |
| `checkedAt` 单位从毫秒改成秒 | 「检查于 X」全变成 1970 / 一天量数字 |
| `/v1/modules/{name}/enabled` 404 开始带 `error` 字段（不再是空 404） | 老引擎被误判成「新引擎但写失败」，弹错误横幅而不是退回灰开关 |
| `enabledSource` 改名 / 去掉 | 只读展示少一项，`enabled` 仍照 capabilities 显示（不拿它做判定） |
| `POST .../enabled` 不再重拉 capabilities 生效 | 界面会停在写之前那一版：圆点 / 汇总 / 筛选都错，直到下次重连 |
| 404 `unknown_module` 改成 200 | 假模块也「写成功」—— 写穿的回执不可信，整条链要重验 |

所以：启动时打 `GET /v1/device` 记引擎版本，About 里显示，出问题先对版本。

---

## 多库（`capabilities.databases`，Nous#177 / Desk#107）

顶层多一格 `databases`（**加法键**，老客户端忽略它）。列库 / 建库 / 改名 / 删库
**各自一个 gate**，形状 `{"enabled": bool, "reason": string?}`：开着不带 `reason`，
关着带一句人话。

```json
"databases": {
  "list":   { "enabled": true },
  "create": { "enabled": true },
  "rename": { "enabled": false, "reason": "库改名要等它静下来" },
  "delete": { "enabled": true }
}
```

Desk 侧的消费（`crates/nousdesk/src/capability.rs`）：

| Feature | 读的键 | 探针路径 |
|---|---|---|
| `DatabasesList` | `databases.list` | `GET /v1/databases` |
| `DatabasesCreate` | `databases.create` | `POST /v1/databases` |
| `DatabasesRename` | `databases.rename` | `PATCH /v1/databases/{db}` |
| `DatabasesDelete` | `databases.delete` | `DELETE /v1/databases/{db}` |

- 四门**共用一个引擎模块** `Data_Databases`，所以不在 `Feature::ALL` 里（那是一模块一面的表）；
  模块门先过，再读逐门的 `enabled`。判定只有 `databases_gate` 一处。
- **不从 404 猜**：老引擎**整块 `databases` 都没有** → 四门全灰，理由逐字
  「引擎版本不支持多库」（`DATABASES_UNSUPPORTED`）。
- 库维度（scoped）路径 `/v1/databases/<db>/...` 是原路径的另一种写法：
  `feature_for_path` 剥掉 `<db>` 后按原路径归属（`…/work/sessions` → `Sessions`），
  不归库清单四门。
- 负向（引擎侧，`wire.md` 的 Nous 那份）：库不存在 → `404`；库在清单里但还没打开 → `503`，
  绝不用空会话 / 空统计冒充。

## 能力粒度：`capabilities.agent`（Nous#156，Desk#79 承接）

`Sessions` 模块的 `enabled` 只说「装没装」，说不了「能不能 steer」「审批门在哪」
「慢客户端会怎样」。桌面端的 `capability.rs` **只读这一块**，不靠 404 猜。

- 顶层 `contract` 从 1 升到 **2**（`whenBusy` 加了 `followUp` 别名、`agent` 是加法块）。
  Desk 的 `CLIENT_CONTRACT` 也跟着是 2：引擎报 1 时界面出「版本不匹配」横幅。
- 块里的值按功能票落地推进；**未实现就写 `false`，不写「大概能用」**。
- 三态：`true` / `false` 整块可用与否；对象表示「同一能力里分几件」，**每件单独给值**
  （压缩的 configure / manual / auto；嵌套工具的 snapshot / events；后台任务的
  observe / signal / abort）。客户端**不许拿对象当 truthy**。

<!-- agent-capabilities:start -->
```json
{
  "contract": 2,
  "snapshot": {
    "cut": "seq",
    "fields": [
      "session", "generation", "live", "entries", "tasks",
      "submissions", "documents", "signals", "context"
    ]
  },
  "events": {
    "identity": [
      "sessionId", "seq", "taskId", "submissionId", "requestId",
      "callId", "parentCallId", "messageId", "entryId"
    ],
    "runIdentity": "live.run.taskId",
    "seq": { "last": "seq", "first": "seqFrom", "gapsAreLossless": true },
    "slowConsumer": "disconnect"
  },
  "features": {
    "signals": true,
    "approvals": false,
    "steer": false,
    "followUp": true,
    "reset": false,
    "handoff": false,
    "compaction": { "configure": true, "manual": false, "auto": false, "triggers": [] },
    "contextExclusions": true,
    "nestedTools": { "snapshot": true, "events": false },
    "backgroundTasks": { "observe": true, "signal": true, "abort": false }
  },
  "whenBusy": {
    "accepted": ["queue", "interrupt", "followUp"],
    "aliases": { "followUp": "queue" },
    "unsupported": ["steer", "reject"]
  },
  "extensions": {
    "protocol": 4,
    "stateDocument": "pi.ext",
    "reload": true,
    "probe": true,
    "registryRefresh": "reload"
  }
}
```
<!-- agent-capabilities:end -->

**Desk-A9（#88）对 `agent.extensions` 的消费**（判据 1/2/3/4）：

- `protocol`：内核支持的扩展协议版本。清单条目自己的协议从 `GET /v1/extensions` 的
  `items[].protocol`（未知字段，在 `extra` 里）取。**两边都声明了才判兼容**：内核 4 +
  条目 3 → 「需重编」（不能假装 hooks 可用）；一边没声明 → 不猜。判定只在
  `nousdesk/src/capability.rs` 一处。
- `stateDocument` / `reload` / `probe` / `registryRefresh`：声明面照收
  （`extension_registry_refresh` / `extensions_reload_declared` /
  `extensions_probe_declared`）。**`registryRefresh` 不当刷新时机用**：装 / 卸 /
  reload 之后 Desk 照常重探一次 caps（一次 GET），声明只是引擎的语义说明。
- reload 后**重探 capabilities** 使按钮 / 键盘 Action 同步（`Desktop::refresh_capabilities`，
  不重启 Desk、不另存一份 caps）—— 判定仍单点。

**上面这段 JSON 是 `nous-app 0.1.50` 现抓的原文**（`/v1/capabilities` 的 `agent` 键，
逐字节）。判据 `crates/nous-engine/tests/fixtures/agent/*.json` 与 `sse.rs` 的单测
逐条钉住；`crates/nousdesk/src/capability.rs` 的 `agent_gate` 是唯一的消费口。

### Desk 侧的十项门（`Feature::AGENT`）

| Feature | 读的声明 | 探针路径 |
|---|---|---|
| `Signals` | `features.signals` | `POST /v1/tasks/{id}/signal` |
| `Approvals` | `features.approvals` | 同 signal（审批走同一投递端点，门不同） |
| `Steer` | `features.steer` | `POST /v1/sessions/{id}/messages` |
| `FollowUp` | `features.followUp` | 同 messages |
| `Reset` | `features.reset` | 同 messages（reset / handoff 现在**没有** `/v1` 入口） |
| `Handoff` | `features.handoff` | 同 messages |
| `Compaction` | `compaction` 的**任意一件**为 true | `POST /v1/sessions/{id}/config` |
| `NestedTools` | `nestedTools.snapshot` | `GET /v1/sessions/{id}/events` |
| `BackgroundTasks` | `backgroundTasks` 的**任意一件**为 true | 同 events |
| `ContextExclusions`（#93） | `features.contextExclusions` | `POST /v1/sessions/{id}/context/exclusions` |

三条规矩：

1. **没有 `agent` 块 = 全部不可用**（老引擎）。不许把「没声明」猜成「大概能用」。
2. **`Sessions` 模块关着时，十项一项都不亮**：它们的端点全在 `Sessions` 行。
3. **理由是引擎给的**：模块关着 → 取 `capabilities.reason.message` 原文；模块开着但能力
   没声明 → 统一那句「服务端未声明这个功能」。客户端**不编**「这个功能还没做」。
4. **灰态同时拦点击与键盘 Action**：`feature_enabled` 与 `disabled_reason` 是同一个
   `feature_gate` 的两种消费方式，判定函数只有一份。

### 新旧 Desk × 新旧引擎矩阵

`#79` 的判据 7：两个方向的错配都得说清会怎样。

| | 旧 Desk（contract 1，不认识 `agent`） | 新 Desk（contract 2，读 `agent`） |
|---|---|---|
| **旧引擎**（0.1.21 一类：contract 1，无 `agent`，快照只有 `generation` + `entries`） | 正常：`whenBusy` 只发 `queue` / `interrupt`；快照少几个加法键没人读 | **横幅报「版本不匹配」**；`agent_gate` 十项全 `Unknown`（灰 + 「服务端未声明」）；SSE 帧没有信封 → `ingest_frame` 退回 `ingest` 的语义（`Envelope::default()`），正文/工具/收尾一字不变；`snapshot.live` 是 `None`，`SnapshotState` 是空基线（`run_active() == false`） |
| **新引擎**（0.1.50：contract 2，有 `agent`，快照九件，帧带信封） | 能跑：多出来的加法键被忽略；`whenBusy` 只发 `queue` / `interrupt`（都是新引擎 `accepted` 里的值）；信封字段被旧的 `serde(other)` 忽略 | 正常：十项按声明亮 / 灰；快照整份换基线；`seq` 跳号不报错；未知关键帧触发 `Refetch` |
| **新引擎 + 只删掉一条声明**（例如把 `signals` 删了） | 行为不变（它本来就不读） | `Feature::Signals` 变灰、点击与键盘都拦住，理由「服务端未声明这个功能」——**删声明必须等于关入口** |
| **新引擎 + 把 `approvals` 翻成 `true`** | 行为不变（不认识审批） | 门自动亮（`agent_gate` 只读声明），但审批**交互**仍归 Desk-A3 #82 —— 那之前只有门没有面板，入口不出现 |

反过来那一格（旧 Desk × 新引擎）有一条要注意：**旧 Desk 的 `CLIENT_CONTRACT` 是 1，新引擎报
2，所以旧 Desk 会出横幅**。这是有意的：`#156` 明确说 `contract` 升到 2，旧客户端不该假装
兼容。真要长期共存，只能在引擎侧给旧客户端一个 contract 1 的投影 —— 那不在本票边界里。

**「旧引擎 × 新 Desk」那一格已由真产物验过**（2026-12-12，#91）：`nous-app 0.1.45`
（build `07a93784`，contract 1）现抓的 `capabilities` 与四帧真流当夹具
（`crates/nous-engine/tests/fixtures/old-engine-0.1.45/`，sha256 与重抓步骤在那边 `README.md`），
`crates/nousdesk/src/compat_tests.rs` 逐格钉住。抓的时候发现那一格**以前是坏的**：
`ingest_frame` 把「没有 `sessionId`」当成「不是这条会话」整条丢 —— 旧引擎连首帧快照都进不来
（正文 / 历史 / 收尾全不动），不是上面写的「一字不变」。修法与回归见 `坑.md` 2026-12-12。
另两格（旧 Desk × 新引擎 / 旧 Desk × 旧引擎）仍要跑旧客户端 GUI，**未验**。

### #79「契约承接」的依据（版本 / contract / 票据）

这条票说的是「承接 Nous#156 的契约」，所以必须写清依据是哪一份，以及**哪些已被真产物确认、
哪些还等上游**（`#156` 已 CLOSED，但契约里仍有未由产物覆盖的部分，不能写成「全部定稿」）：

| 依据 | 值 | 怎么核的 |
|---|---|---|
| 引擎产物 | `nous-app 0.1.50`，`--version` = `nous-app 0.1.50 (build f555d43a, x86_64-unknown-linux-gnu)` | 远程开发机 `GET /v1/capabilities` / `GET /v1/_routes` / 11 条 faux 场景现抓 |
| ⚠ build 来源 | `f555d43a` **不在** Nous 仓 `main` 的 tag 里（`v0.1.50` tag 是 `74f860d4`）。它是集成分支的构建 —— **运行时行为以这个二进制为准**，不以 tag 源码为准 | `git cat-file -t f555d43a` → 不存在 |
| contract | `2`（`whenBusy` 加 `followUp` 别名、`agent` 是加法块、快照九件） | `caps.contract == 2`；`CLIENT_CONTRACT = 2` 对应 |
| 契约总票 | Nous#156 **CLOSED**（2026-12-02）；D1 inbox Nous#150 **CLOSED** | `gh issue view` |
| 源码契约（inbox） | `crates/Pi/Durable/src/harness/inbox.rs::InboxItem`（`mode` 标签枚举） | 直接读 `main` 源码；**未被任何产物验过**，见「被上游阻塞」 |

**已由 0.1.50 真产物确认**：`capabilities.agent` 块逐字段（`agent_contract.rs` 对表）、
`/v1/_routes` 191 条、SSE 信封（`sessionId` / `seq` / `seqFrom`）、快照九件与 `pi.live`
缺席语义、11 条 faux 首帧、`signal` 端点在路由表里。

**仍等上游（不在本票宣称「已定稿」）**：
- **填了内容的 `pi.inbox` 真实夹具**：0.1.50 根本不写 `pi.inbox`，`scenarios.rs` 的场景桩形状
  又与真实 `InboxItem` 不符 → 强类型按源码建，**未由产物验**（见 `#### pi.inbox` 那条）。
- **`pi.usage` 强类型**：Desk-A8（#87）已承接强类型（`crates/nous-engine/src/usage.rs` 的
  `UsageDocument`：`{models: {provider/modelId: Usage}, tools: {toolName: Usage}}`）。
  统计语义（`/v1/stats/*` 投影）仍以引擎为准，Desk 不从文档自己算账单。
- **审批 / steer / reset / handoff / compaction 的行为本体**：`capabilities` 里大多是 `false`，
  门先按声明亮 / 灰；真跑通是 #133–#155 与 Desk-A3 之后的票。

### 夹具（真实，不是按 Desk 实现反向编的）

`crates/nous-engine/tests/fixtures/agent/` 是 `nous-app 0.1.50` 的 11 条 faux 场景
（`NOUS_FAUX_SCENARIO=<name>`，目录见 Nous `docs/faux-scenarios.md`）**现抓的首帧**：

| 文件 | 场景 | 能画什么 |
|---|---|---|
| `multi-message.json` | `multi-message` | 空会话的首帧（连发两条的序列在 `sse.rs` 里另有一条断言） |
| `afterrun.json` | `afterrun` | `run.afterRun.tasks` + 活 `pi.afterRun` 任务；答已落库、会话仍忙 |
| `retry-poll-limit.json` | `retry-poll-limit` | `generation.retry` / `deferred.pollAt` / `run.turns=5` / `runFailure.reason=turn_limit` |
| `park.json` | `park` | 工具槽 `sleeping` / `waiting`；任务 `sleeping`（带 signal 键）与 `waiting`（`policy:any`） |
| `approval.json` | `approval` | 审批门：等着的键、已到未消费的键、过期值（不进快照） |
| `nested.json` | `nested` | 父工具 + 两个嵌套槽（`parentCallId` / `taskId` / `output` / `summary`） |
| `steer-followup.json` | `steer-followup` | `run.inputs`、`submissions` 的 `requestId`；**`pi.inbox` 那份是场景手写桩（`{kind,submissionId}`），与真实 `InboxItem` 契约不符 —— 别拿它当 `pi.inbox` 形状的依据（见上「被上游阻塞」）** |
| `reset-handoff.json` | `reset-handoff` | `context.startEntryId` 落在 `pi.reset`，旧 entry 仍在 |
| `compaction.json` | `compaction` | `live.compactions` / `compactionFailure` / `pi.compaction` 的 `firstKept` 边界 |
| `recovered.json` | `recovered` | kill -9 之后**收尾的**现场：历史里只有一个 assistant 气泡，`generation` 已清 |
| `slow-stream.json` | `slow-stream` | 空会话的首帧（40 token/s 的多帧序列另有一条断言） |

**旧引擎那一格的真产物**（不是新引擎的加法键）：

| 目录 | 产物 | 能画什么 |
|---|---|---|
| `old-engine-0.1.45/` | `nous-app 0.1.45`（build `07a93784`，contract **1**，**无 `agent` 块**） | `capabilities.json` 原样（16 个模块全 enabled、`resources` 缺键）+ `frames.ndjson` 四帧真流（snapshot 只有 `session` + `entries`，**每帧都没有 `sessionId` / `seq`**）。读它的是 `crates/nousdesk/src/compat_tests.rs`：横幅、十项全灰、页面门表、端点灰理由、**无信封帧照进**（#91 抓到的真 bug） |

复现（远程开发机，`nous-app` 0.1.50）：

```bash
NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=<name> NOUS_LISTEN=127.0.0.1:0 nous-app
curl -N -H "Authorization: Bearer <token>" \
  "http://<addr>/v1/sessions/1/events" | head -1   # 第一帧 data: 就是这份夹具
```

**诚实边界**：`状态` 类型的场景给的是**形状**，不是引擎把状态跑过去的过程（park / 审批 /
压缩 / steer / reset 的转移动本体在 Nous #133–#155）。夹具不按 Desk 当前实现反向编造 ——
`nested.json` 里那两个嵌套槽 Desk 现在还画不出来（工具时间线归 Desk-A2 #81），夹具照抓。

## 旧面板取数：已删（Desk#13）

数据监控室前五屏原来走旧面板的四五个只读接口，那个客户端和随附快照夹具已整文件删除。
现在这些屏按 capabilities 灰掉并给理由；`Desk#12` 已接上 `/v1/stats/*`，数据原样取、不在客户端重算。
归档屏仍走 `GET /v1/archive`（未实现，灰 + 理由）。
2026-11-21 起 Nous#67 已实现，归档屏反向为真拉；见 `decisions.md` 的相关条目。

## documents 一族（12 条，Desk#16 甲案）

`GET /v1/documents/{kind}` 列出该 kind 的文档（引擎按 kind 定 section）；
其余端点以 `{kind}/{section}/{name}` 为路径段，**客户端不解释 kind 的业务含义**。
全部经 `crates/nous-engine/src/documents.rs` 的 `DocumentClient` 转发，
自建 client 一律 `with_token`（走 `crate::auth`），未知字段原样收在 `Value` 里透传。

| 方法 | 路径 | 我们依赖的字段 / 用法 |
|---|---|---|
| `GET` | `/v1/documents/{kind}` | `{kind, section, items[], resolved}`；列表条数 > 0 即判据 2 |
| `GET` | `/v1/documents/{kind}/{section}/{name}` | `{kind, section, name, fields, etag}`；`etag` 是写回的乐观锁 |
| `PUT` | `/v1/documents/{kind}/{section}/{name}` | body = `{fields, …}`；`If-Match` **走 header**。409 = 别人先改了，回包 `etag` 是磁盘版本；客户端把 409 + 磁盘版本原样交 UI 显示 |
| `POST` | `/v1/documents/{kind}/{section}` | body 同 PUT；`201` + `{kind, section, name, etag}` |
| `POST` | `…/{name}/rename` | `{to}` → `{ok, refs, …}` |
| `POST` | `…/{name}/publish` | 通用 action，引擎只在字段上记 `action` |
| `POST` | `…/{name}/reload` | 同上 |
| `GET` | `…/{name}/validate` | `{ok, errors[], warnings[], resolved}` |
| `GET` | `…/{name}/history` | `{kind, section, name, commits[]}`；`commits[].hash` = `r{seq}`，`at/author` 可为 `null`（不是 git sha）。喂进现有提交历史面板 |
| `GET` | `…/{name}/history/diff?hash=&path=` | `{kind, section, name, path, before, after}`；两份**全文 JSON**（不是 git patch，不是文本）。`before=null` = 那边没有这个文件。喂进现有行级 diff 面板 |
| `GET` | `…/{name}/pending` | `{kind, section, name, head, dirty, units[], aheadCommits[]}`；喂进现有待提交面板 |
| `GET` | `…/{name}/pending/diff` | 同 history/diff 的形状，比的是最新 base 之后叠的 delta |

**形状适配**：引擎回的 `before/after` 是 JSON 对象；`documents_file_diff()` 用
`serde_json::to_string_pretty` 把它变成文本再画（行级 diff 面板只认文本）。
`history` 的 `commits[]` / `pending` 整包直接 `from_value` 进现有 `Commit` / `Pending`，
未知字段仍由它们各自的 `extra` 收着。

> 这 12 条**不在**「合同外调用」名单里：本节就是它们的字段合同。

## 元素库（`/v1/elements*`，2026-11-23 起）

一个元素 = 私库根（`NOUS_ELEMENTS`）下一个 JSON 文件：`groups/<id>.json` / `packages/<id>.json`。

**模块名**（`/v1/capabilities` 的 `modules[].name`）：2026-11-27 由 `elements` 改成 **`Element_Core`**（规则 12，
端点一条没动）。同家族的 `Models` 是编目插件（`GET /v1/models/elements`），**不是**这一页。Desk 认
`Element_Core`，旧名 `elements` 留在 `Feature::Elements` 的别名表里 —— 客户端与引擎是两条发布线。

| 端点 | 我们读的字段 |
|---|---|
| `GET /v1/elements` | `repo{root,present,head,branch,dirty,ahead,behind}`、`groups[]`、`packages[]`（每条 `id` / `fields` / `etag` / `state` / `detail`）、`resolved{groups,missing[]}` |
| `GET /v1/elements/{kind}` | `items[]`（同一条的形状） |
| `GET /v1/elements/{kind}/{id}` | `fields`、`etag` |
| `PUT /v1/elements/{kind}/{id}` | body `{fields, base?, requestId?}`；回 `{commit, etag, pushed, refs, replay}` |
| `POST /v1/elements/{kind}` | 同 PUT，`id` 取 `fields.id`，201 |
| `DELETE /v1/elements/{kind}/{id}` | `?base=&requestId=`；回 `{commit, pushed, refs, replay}`（**没有 `etag`**） |
| `POST /v1/elements/push` | `{pushed, repo}` |

四条会咬人的语义（2026-11-24 实测，`scripts/check-desk.sh` 的 `elements.*` 钉住）：

- **`base` 就是 `If-Match`**：不符 → **409，盘上一个字节都不动**。所以客户端只能
  「409 → 重读 `etag` → 让人再点一次」。`base` 不给 = 不带这个头（照删、照写）。
- **不存在 / 已经被删了 → 404**，不是 200。
- **DELETE 的 `requestId` 重放回 404，不是 `replay: true`**：`nous_elements::remove` 先
  `read_file` 就 NotFound，幂等检查在更后面。重放**不会**写第二次，但别指望那句 `replay`
  （PUT 的重放才是 `replay:true` + `commit:null`）。
- `state:"problem"`（坏 JSON）时 `fields` / `etag` 都是 `null`：标红这一条，`base` 也发不出去。

## 插件文档（`/v1/plugins/{name}/readme`，内核 0.1.25 起）

设置 → 关于 → 插件页的「读文档」用它。每个插件一份 ≤300 汉字的人话 README，规则在内核仓
`docs/plugins.md` 第 7 条。

- **成功 200**：`{module, version, markdown, bytes}`。`module` 是引擎模块名，`version` 是文档
  所属的引擎版本，`bytes` 是正文字节数（客户端只拿它显示大小，不参与判定）。
- **404 `unknown_module`**：名字不在引擎的插件名单里（拼错 / 不是插件）。
  名单口径随内核 #97 变过一次：以前是 `meta::MANIFEST` 那 16 个端点模块，
  现在是盘上 `plugin.toml` 全集 —— **依赖层的库（`durable` / `wire` / `routes` …）也能读**。
  老引擎仍然只认端点模块：对库的请求回 `unknown_module`，客户端照实说「引擎不认识这个模块名」，
  不假装文档不存在。
- **404 `readme_not_installed`**：名单里有，但产物目录没带这份文档 —— 部署漏同步。
  客户端把这两种**分开说**：前者提示「引擎版本旧」，后者提示跑
  `scripts/deploy.sh --docs-only` 同步（不重编译、不重启）。
- **文档不进二进制**：源码 `crates/<vendor>/<module>/README.md`，部署时同步到产物目录的
  `docs/plugins/<module>.md`；端点运行时读盘（mtime + 长度做缓存键），改文档立刻生效。
  `NOUS_DOCS_DIR` 可覆盖文档根。
- **客户端不缓存跨会话**：`plugin_doc.rs` 按模块名存在内存里，关设置页清空 —— 文档跟引擎
  版本走，换引擎重连后不该看到上一版的正文。

## 模块依赖图（`/v1/modules/graph`，内核 0.1.41 起）

设置 → 关于 → 插件页的「关系」块（它依赖谁 / 谁依赖它）。数据是内核
`AboutME_ModuleRelationshipNetwork` 插件发的一张**只读投影**：把各插件 `plugin.toml` 的
`[requires]`（crate 边）拼成图，构建期内嵌在产物里，启动零 IO。

- **成功 200**：
  `{"generatedFor":"0.1.41","nodes":["Device",…],  "edges":[{"from":"Device","to":"Routes","via":"nous-routes"}],"unmapped":["nous-fixture"]}`
  - `nodes` 是**模块全名**，与 `/v1/capabilities` 的 `modules[].name` 同一套字面量 ——
    客户端只做字符串相等，不存「名字 → 中文」的对照表（规则 9）。
  - `edges` 是 `from → to`（依赖方 → 被依赖方）单向边；`via` 是被用到的**包名**。
    **反向关系由客户端自己建索引**：引擎再发一份就是第二个真相。
  - `unmapped` 是「被依赖但没有对应模块」的包名（例如只给 dev 的夹具）。图不完整时要说
    出来 —— 客户端把这条清单显示在关系块底部。
  - `generatedFor` 是生成这份清单的引擎 release。客户端**不拿它做功能判定**，只在
    「模块不在图里」时说明图是哪一版。
- **只表达 crate 边**：语义依赖（「`Extend` 干活得靠 `env` 给路径」）内核里没有字段，
  这张图也没有 —— 客户端**不许**猜补一条。
- **没有这条端点**（0.1.41 之前的产物）：axum 的空 404，客户端把关系块**整块不显示**，
  不画「谁都不依赖谁」的假图，也不写「无依赖」。
- **不算环**：内核 `tests` 断言无环；客户端只做一跳（不递归），所以真出现环也只是
  列表里各出现一次。
- **缓存**：`plugin_graph.rs` 一次会话拉一次，关设置页 / 重连清空 —— 图属于某个 release。

**`nodeInfo`（内核 0.1.43 起）**：`{"name":"durable","layer":"kernel","version":"0.3.0",
"crate":"pi-durable","vendor":"Pi"}` —— 每个节点一份册页，字段是**清单原文**（`plugin.toml`），
缺的写空串。依赖层的库不在 `capabilities` 里，这是它们的版本 / 层 / 来源 crate / 供应商
唯一来源。空串一律显示 `—`（含义是「清单里没写」），不许拿引擎版本顶上。

**内核 #97 的 vendor 口径（2026-11-29）**：供应商重划成 `Pi` / `Nous` / `Trigger` /
`Library` / `Element` / `Data` / `AboutME`，胶囊**原样显示**（不降小写、不翻译）。
`vendor = "Pi"` 是**出身标签**（上游提货台账 `rpi` / `pi` 那两行），**不是**「无端点」的分类 ——
`ai` / `chord` / `durable` 三个 Pi 模块都不声明端点，所以只在图里、不在 `capabilities` 里。
模块名同时改了一批（`Fixture` `Routes` `Runtime` `Server` `Store` `Telemetry` `Tools` `Wire`
`Dispatcher` `Extend-Probe` `Extend-SDK`）：图节点名跟着变，客户端不解析名字
（`plugin_graph.rs` 只按字符串建索引），但 `capability.rs` 的短名匹配表要先核对一遍 ——
库**不该**落到任何 `Feature` 上（`Extend-Probe` / `Extend-SDK` 是库，不是「扩展」页）。

**内核 #99 的改名（2026-12-04）**：7 个模块改名 + 供应商再划一档。客户端**仍然是零改动**
（`plugin_title()` / `vendor_label()` 都是原样透传），变的是**用来看它的那张表**：

| 引擎 #97（旧） | 引擎 #99（新） | vendor |
|---|---|---|
| `sessions` | `Sessions` | Nous |
| `repo` | `Repo` | Nous |
| `presets` | `Presets` | **Template**（新建） |
| `presets-admin` | `Presets-Admin` | **Template** |
| `combos` | `Combos` | **Template** |
| `Nous_Prompts` | `Prompts` | **Library** |
| `AboutME_ModuleRelationshipNetwork` | `About_Modules` | **Settings**（新建；`AboutME` 供应商删除） |

- `capability.rs` 的登记名**仍是小写短名**（`sessions` / `presets` / `combos` / `prompts`）：
  `flatten()` 只降小写、滤标点，`Sessions` 与 `sessions` 归一后同一个词 —— 命中不受影响，
  也不需要往 `module_aliases()` 里加任何东西。
- `Presets-Admin` 带连字符，flatten 剥掉后是 `presetsadmin`：**不许**撞上 `Presets` ——
  撞上就会让预设页拿管理模块的 `enabled` / `reason` 回答自己的可用性（同 #27 的 `Extend-Probe` 坑）。
- `modules[]` 还是 16 行；图节点 **32** 个（#98 之后 `Presets` / `Presets-Admin` 各有目录，
  图上也不再合并成一个节点 —— 见下段「31 对 16」那一处的更新）。
- `About_Modules` 在 `capabilities` 里，插件页照实列成模块；点「读文档」读得到
  `docs/plugins/About_Modules.md`。**旧名 404**（`GET /v1/plugins/AboutME_ModuleRelationshipNetwork/readme`
  也一样）—— 白名单跟着改名走，不是两张表。
- `plugin_page.rs` 的 `UNREGISTERED` **只留历史名**（`AboutME_ModuleRelationshipNetwork`，同
  `module_aliases()` 的规矩）：新名在 `plugin.toml` 里，新引擎走「在 caps 里就是模块」；
  表里多写一个当前名就是第二份模块名单。连新引擎时它永远不触发。

**图比 `capabilities` 宽**（`Desk#21`）：真机 0.1.41 上 `nodes` 31 个、`capabilities.modules`
15 个（同 crate 的 `presets` / `presets-admin` 在图上只有一个节点，所以是 14 对 15）。
内核 #97 之后是 **31 对 16**（盘上 `plugin.toml` 全集 31 份；改名后 `Tools` / `Telemetry` /
`Wire` / `Store` / `Server` / `Runtime` / `Routes` / `Fixture` / `Dispatcher` /
`Extend-Probe` / `Extend-SDK` 都还在图上，没有新增 / 删除模块）。
内核 #99 之后是 **32 对 16**：同 crate 的 `Presets` / `Presets-Admin` 不再合并成一个节点。
多出来的那些 **`capabilities` 里没有版本 / 层 / 端点**，客户端只拿得到两个东西：名字，
和从入边的 `via` 反推的包名。于是：

- 插件页列表多一段「依赖层 · 库」（图里有、`capabilities` 里没有），按**被依赖数**降序。
- 库的详情不借用引擎版本冒充自己的版本，也不硬撑一份空端点列表 —— 写「库不提供端点」，
  真正的信息是关系图（它依赖谁 / 谁依赖它）。
- 迷你图的三类节点：模块**实心**、库**空心**（虚线）、未登记琥珀。

**「未登记」的来历与现状（2026-11-28）**：`AboutME_ModuleRelationshipNetwork` 的
`GET /v1/modules/graph` 曾经「能打到但不进清单」—— 它在 `capabilities.modules` 和
`/v1/_routes` 里都没有名字。内核侧已用**补登记**修掉（提交 `9f453fb`「关系网补进
MANIFEST」）：引擎 **0.1.42** 起 `capabilities.modules` 是 16 个，它自带两条端点
（`GET /v1/modules/graph` + `GET /v1/modules/updates`，`plugin.toml` 0.2.0）。

`plugin_page.rs` 的 `UNREGISTERED` 那张表因此**只剩向后兼容的作用**：

- 连 **0.1.42 及以后**：它在 `capabilities` 里，[`Index::build`] 的「在 caps 里就是模块」
  先把它变成 `Kind::Module`，那张表**永远不触发**（死代码，但无害）。
- 连 **0.1.41 及更早**：它仍不在 `capabilities` 里，那张表是唯一能让界面说真话的东西 ——
  删掉它，`AboutME` 就会按「图里有、caps 里没有」掉进「库」那一段，显示「库 · 零端点」，
  而它明明有端点。

所以这条**不是补数据、是兜底**；确定不再支持 `0.1.41` 的那天，连同 `Kind::Unregistered`
和列表「未登记」那一段一起删。

**反悔点**：如果图的边开始被拿来做**功能判定**（「依赖没启用就灰入口」），这条就不能只是
只读投影，得先在内核给语义依赖一个手写字段并对它做判据。如果模块数涨到几百、图过 MB，
一次给全会变成启动负担 —— 那时改按模块取 / 分页。

**反悔点**：如果以后 README 里要有截图或链接到别的端点，这个只回 markdown 正文的形状不够；
那时要么改成回 `{markdown, assets:[…]}`，要么把图片也放进 `docs/plugins/` 并约定相对路径。

## 模块版本对照（`/v1/modules/updates`，内核 0.2.0 起）

设置 → 关于 → 插件页的「有没有新版本」。数据是内核 `AboutME_ModuleRelationshipNetwork`
发的只读对照：**这个产物里装的版本 vs 仓库 `main` 上的版本**。

- **成功 200**：
  `{"available":true,"checkedAt":1764661200000,"source":"https://…/plugin-versions.json",
  "stale":false,"server":{"current":"0.1.41","latest":"0.1.41"},
  "modules":[{"name":"Device","current":"0.11.0","currentSource":"module","latest":"0.12.0"}],
  "missing":["telemetry"],"onlyInManifest":[],"error":null}` —— 字段语义逐个在
  `crates/nous-engine/src/types.rs` 的 `Updates`，这里不抄一份清单。
- **我们怎么用**：
  - `latest` 只用来**显示**；「谁新」由客户端纯函数比（`crates/nousdesk/src/version.rs`，
    `X.Y.Z` + 预发布 + build metadata；解析不了就是「不知道」，**不是「不是新版」**）。
  - **只有 `currentSource == "module"` 才比**：不是的话 `current` 是回落值，拿它跟模块清单比
    会把「某个模块落后」说成「引擎落后」——那种模块只报仓库值，不挂徽标。
  - `missing` / `onlyInManifest` 各说一句（后者 = 引擎比仓库旧），**不许**把 `latest:null`
    当「最新」。
- **`available:false` 不是「全都是最新」**：一次都没拿到上游。`stale:true` 表示这次没拿到
  新的、回的是上次缓存 —— 数据照给，界面标「上次的数据」。
- **永不 5xx**：上游挂了也是 200，靠上面三个字段说清楚。所以 `Ok(回包)` **不等于**
  「拿到了最新版」，UI 必须看 `available`。
- **没有这条端点**（0.2.0 之前的产物）：axum 的空 404，客户端**整块不出现** ——
  列表不加按钮、详情不多一行，跟今天一模一样。
- **缓存**：`update_check.rs` 进插件页拉一次；「检查更新」走 `?refresh=1` 穿透引擎那 6 小时
  缓存；**重连引擎清空**（对照的一半是「这个产物装着什么」）。客户端不自己存一份
  `latest` —— 引擎那边已经有缓存，再存一份就是第二个真相。

**反悔点**：如果以后要「一键升级」，那是另一条链（写盘 / 重启），这条端点不承担；
如果内核把 `latest` 的定义从「仓库 `main`」改成「最新 release tag」，客户端不用改（只显示），
但文案里的「仓库」要跟着改。

## 模块启停（`/v1/modules/{name}/enabled`，内核 Nous#95 / Desk 0.9.x）

设置 → 关于 → 插件详情「状态」那颗开关写穿这里。客户端**不在本地存第二份启停表**：
写成功就重拉 `GET /v1/capabilities`，列表圆点、汇总「禁用 N」、筛选都从这一份对齐。

- **成功 200**：
  `{"name":"Device","enabled":false,"changed":true,"version":7,
  "appliedAt":"2026-12-02T…Z","routes":{"enabled":164,"total":168},"requestId":"…"}`。
  `requestId` 必填（uuid 或等价的一次动作一个的锚）：重放回第一次回执，`version` 不涨、
  `changed` 仍是第一次的值（和置顶同一套幂等语义）；`routes` 是这次覆写后真生效的路由计数。
- **错误**：404 `{"error":"unknown_module"}` / 422 `{"error":"module_required"}` /
  400 `{"error":"missing_request_id"}`。关掉的模块自己的端点随后回 404
  `{"error":"module_disabled","module":"…"}`。
- **老引擎兼容**：404 且回包**没有 `error` 字段**（axum 的空 404）= 没这条端点。
  客户端**不弹错误横幅**，把开关退回灰的 + 一句「这版引擎不支持启停」。
  这个判断只认 body 有没有 `error`，不靠试打猜。
- `capabilities.modules[].enabledSource`：`manifest` = 发行清单原值，`override` = 运行时覆写。
  客户端只透传收着（`Module.enabled_source`），不拿它另算一份状态。
- `required:true` 的模块开关直接灰 + 「必需模块，不能停」—— 这个约束由引擎 422 兜底，
  客户端先拦住是为了不让人白跑一趟。

**反悔点**：如果内核把覆写存进客户端本地（而不是引擎侧），那就不是写穿 —— 两台机器、
重连、重装全都会分叉，和置顶那次是同一个错误。要支持「按设备不同启停」也得在引擎侧加
作用域，不在 Desk 存。

## 合同外调用（客户端在用，本文件没写）

### 附件（POST /v1/resources，Nous#123 / Desk#73）

**依据面**：内核 `Nous#123` 的 `wire.md`「附件（#123：`/v1/resources*`）」一节 +
`crates/Nous/Sessions/src/resources.rs` / `routes.rs`（真 router + 真盘的 5 条判据）。
形状由内核定；客户端只转发，不改消息格式。

| 方法 | 路径 | 请求体 / 回包 |
|---|---|---|
| `POST` | `/v1/resources?name=<原文件名>` | **裸字节**，`content-type: application/octet-stream`（内核把它当 mime 存）。`201` 回 `{ id, name, bytes, sha256, createdAt }`；未知字段透传（`ResourceRef.extra`）。 |
| `GET` | `/v1/resources/{id}` | `200` 回 `{ id, name, bytes, sha256, mime, createdAt }`。**谁在用**：用户气泡里 resource 卡片的 `bytes` / `mime`（`app.rs::load_resource_refs` → `EngineClient::resource_meta`）；上传 201 回包先入缓存，缺字段 / 历史消息再 GET。 |
| `GET` | `/v1/resources/{id}/content` | 正文原样，`content-type` 是存下来的 mime。客户端没有调用点，夹具 / `ENGINE_ROUTES` 不登记。 |

- `name` 走 **query**（不做 multipart）：`EngineClient::resource_upload` 用
  `Url::query_pairs_mut().append_pair` 编码 —— 中文空格 `+` `&` `#` 原样到内核。
- 错误按 `{error}` 原文透传，客户端不重试、不静默改名：`413` 单文件 > 10MB / 盘上总量
  > 512MB；`400` 名字含 `/` `\` `..` 控制字符或空；`503` 进程没装配附件存储。
- 能力位：`GET /v1/capabilities` 的加法键 `{ "resources": { "upload": true } }`
  （`Capabilities::resources_upload()` 缺省 `false`）。Desk 的门仍是两半：引擎声明 ∧
  `CLIENT_ATTACHMENTS_READY`（Desk#73 起为 `true`）。
- 引用怎么进消息：**内核不碰消息格式**。客户端把 `resource #<id> <原名>` 写进正文末尾
  （`attachments::Upload::reference`），原文仍留在输入框；气泡卡片由渲染层认这行正文，
  `attachments::split_references` 只认严格形状，消息始终是普通正文。
- 夹具：`POST /v1/resources` 与 `GET /v1/resources/:id` 手加进
  `crates/nous-engine/tests/fixtures/routes.json`（module `Sessions`、`:id` 形态，184 → 186）；
  `/content` 客户端没调用点，不登记。真产物 `/v1/_routes` 复核待办。

**27 条 + 资源/触发器写回族**。来源是**真引擎的行为**，不是某份文档 —— 它们整包转发
（`serde_json::Value` 进、`Value` 出），所以没进「我们依赖的字段」清单。**形状以
`crates/nous-engine/src/types.rs` 为准**（那是客户端真实期望），要改这里先改那份类型；
资源写的请求体在 `crates/nous-engine/src/resource.rs`（`NewSkill` / `NewPrompt` /
`NewExtension` / `SaveFile`），触发器写在 `crates/nous-engine/src/triggers.rs`
（`NewTrigger` / `TriggerPublish` / `TriggerMutation`）。这些端点在 `dead_paths.rs` 里
都标 `等票`，引擎未声明前 UI 灰掉、不发请求。

### 归档（2）

| 方法 | 路径 |
|---|---|
| `GET` | `/v1/archive` |
| `POST` | `/v1/archive/:id/restore` |

### 会话配置 / 归档 / 撕原件（3）

| 方法 | 路径 |
|---|---|
| `POST` | `/v1/sessions/:id/archive` |
| `POST` | `/v1/sessions/:id/purge` |
| `POST` | `/v1/sessions/:id/config` |

> **`/config` 的 `model` 必须是对象 `{provider, modelId}`**（引擎 `configure_session` 原样存进
> `pi.agent.model`，`/v1/sessions` 再按对象拼回 `"provider/modelId"` 字符串）。发字符串会被存成
> 字符串、列表投影读回 `null` —— 会话设置模型列就永远空、换模型档位被夹回 `off`（`坑.md` 2026-12-03）。
> Desk 侧已用 `ModelRef` 发对象。

### 预设端点（TS 内核同形，Nous#60 恢复）

`Desk#11` 曾把这一族收窄成 12 条并丢掉 `resolved` / 扁平 `spec`，导致模板页画不出关系图、
「开一条新对话」对引用失效的模板也照亮。2026-11-22 按 TS 内核（`presets.js` +
`presets-api.js`）恢复，判定由引擎的 `nous-presets-admin` 给，客户端只消费。

| 方法 | 路径 | 说明 |
|---|---|---|
| `GET` | `/v1/presets` | 段清单：`{ root, sections: [{ id, title, count, manifest, checker }] }` |
| `GET` | `/v1/presets/:section` | overview：`{ section, title, root, repo, presets, archived, categories }` |
| `GET` | `/v1/presets/model` | 能引用的模型清单 |
| `GET` | `/v1/presets/:section/order` | 盘上的排序表 |
| `PUT` | `/v1/presets/:section/order` | 整段顺序 |
| `GET` | `/v1/presets/:section/categories` | 类别名册（词表 ∪ 挂载，父在子前） |
| `POST` | `/v1/presets/:section/categories` | 词表增 / 删 / 改名 `{ op, name, to? }` |
| `POST` | `/v1/presets/:section/category` | 改一条预设挂着的类别 `{ name, category }` |
| `POST` | `/v1/presets/:section/create` | 起手式：`spec` / `from: "device"` / 空白 |
| `POST` | `/v1/presets/:section/rename` | 改名（目录 + 清单 `name` + 引用它的终极模板 `session`） |
| `POST` | `/v1/presets/:section/archive` | 搬进 `<段>/.archive/<名>/`，body `{ name }` |
| `POST` | `/v1/presets/:section/restore` | 搬回，body `{ name }` |
| `POST` | `/v1/presets/:section/purge` | 彻底删除归档副本，body `{ name }` |
| `GET` | `/v1/presets/:section/validate` | 只读校验（`?name=`），回 `{ ok, errors, warnings, spec, resolved }` |
| `POST` | `/v1/presets/:section/validate` | 同上（草稿用 `{ spec }`） |
| `GET` | `/v1/presets/:section/resolve` | 只要解析结果 |
| `POST` | `/v1/presets/:section/resolve` | 同上 |
| `GET` | `/v1/presets/:section/files` | 一条预设目录里的文件 |
| `GET` | `/v1/presets/:section/file` | 单文件原文 `{ text, etag }` |
| `PUT` | `/v1/presets/:section/file` | 写回单文件（写清单先过形状闸） |
| `GET` | `/v1/presets/:section/pending` | 仓状态 + 待提交单元 |
| `POST` | `/v1/presets/:section/sync` | 提交这一段 |
| `POST` | `/v1/presets/:section/publish` | 形状闸 → 提交这一段 |
| `POST` | `/v1/presets/:section/reload` | 重扫 |
| `GET` | `/v1/presets/:section/:name` | 单条原文 + ETag |
| `PUT` | `/v1/presets/:section/:name` | 建或覆盖（`If-Match`；`?dry_run=1` 校验不落盘） |
| `PATCH` | `/v1/presets/:section/:name` | `{archived}` / `{name}` / `{category}` / `{order}` |
| `DELETE` | `/v1/presets/:section/:name` | 软删 = 搬进 `.archive/` |
| `POST` | `/v1/presets/:section/:name/copy` | `{name, requestId}` |
| `GET` | `/v1/presets/:section/:name/revisions` | 引擎内修订清单 |
| `GET` | `/v1/presets/:section/:name/revisions/:n` | 某一版原文 |
| `POST` | `/v1/presets/:section/:name/rollback` | `{n, requestId}` |

`presets[]` 的每行带 `name` / `summary` / `description` / `category` / `spec` / `specError` /
`tracked` / `dir` / `resolved` / `version` / `sha` / `order`；`spec` 是**整份扁平清单**
（不再包一层 `spec` 键）。写端点统一带 `requestId`，并发用 `If-Match`（ETag = version）。

**例外：`POST .../categories` 没有幂等回执。** 体只认 `{ op, name, to }`（`requestId` 带上了也不读），
回包是 `{ section, categories, touched, presets }` —— 没有 `version` / receipt。所以别把它当置顶那种
「同锚重放回第一次回执」：`rename` 重放只是再跑一遍前缀改写（老路径已不在，第二次什么都不动），
可验的证据只有结果层。客户端仍照「写端点统一带 `requestId`」发，将来对齐时有锚；
**挪类别层级也走这条 `rename`**（`{name: 老路径, to: 新父/叶子}`），引擎按前缀改词表和每条预设的
`category`，`touched` 就是被改写的预设条数。
归档是**搬目录**（`<段>/<名>` ↔ `<段>/.archive/<名>`），不是 `archived.json`。
发布 / 同步走 `nous-repo`（`POST /v1/repos/presets/commit` 仍是私库 git 面）。
diff 由 Desk 对「当前原文 vs 第 n 版原文」做文本计算（`crates/nous-engine/src/diff.rs`）。
`specError` 非空 = 这条写坏了，不出现在选模板列表（老引擎的 `problem` 字段同样收）。

### 私库写回（15；等票 Nous#75）

`POST /v1/{skills,prompts,extensions}/create`、`GET .../{files,file}`、
`PUT .../file`（body `SaveFile`，带 `base` 做并发闸）、`POST .../publish`
（body `{message?}`），以及三仓 `/{op}` 旧拓扑化石（不可再调用）。
UI 入口在 `resource_write.rs`，形状在 `resource.rs`。

### 触发器工程面（20；Nous#95 + 排序 + 历史/回滚 + 清单校验 + 试跑 + 发布前 preflight）

### 扩展发布历史 / 回滚（2；Desk#67 + 内核 Nous#116）

- `GET /v1/repos/extend/history?name=<name>&limit=<n>` → `{"items":[{hash, at, actor, message, version?, summary?}]}`
  - `items` 是**动过这个目录的 commit**（`git log -- <ext>/`），引擎已按新到旧排好 ——
    客户端**不许**再排一次。同一仓里的技能 / 提示词提交不混进这条时间线。
  - `version` / `summary` 从该提交里的 `<ext>/nous.json` 读，**两个都是可选的**：
    没打 tag 的旧提交没有 `version`，列表回落 7 位短 sha（客户端不造「v?」）。
  - 名字走 **query**（与 `status` / `pending` 同款拓扑），不做 `/:name/history` 路径段。
  - 这条路由内核本来就有（夹具里是 `GET /v1/repos/:repo/history` 模板）；新的是两个字段。
- `POST /v1/repos/extend/rollback`（body `{name, hash}`）→ `{name, hash, head, filesChanged[]}`
  - **checkout 完就停**：不 commit、不 push、不动 HEAD。回滚后盘上是旧版、引擎跑的还是新版 ——
    要人看一眼再点发布（「自动生效」恰恰是危险的那一半，decisions 2026-12-05）。
  - **没有 `requestId`**：checkout 同一版两次结果相同，天然幂等。
  - `filesChanged` 是相对仓根的路径（`<ext>/index.js`），客户端原样画。
  - 错误：`hash` 不存在 → **404 `该版本不存在`**；同名 unit 正在发布 → **409 `正在发布`**
    （Nous#109 的 busy 锁）；`repo != extend` → **404 `该仓不支持回滚`**。都不许当成功。
- 确认层点名的草稿路径来自既有的 `GET /v1/repos/extend/pending`（`units[].paths[]`），
  客户端只筛出这个扩展那一条 —— **不新开端点、不自动 stash**。

**`files` / `file` 也喂全文搜索**（Desk#70）：搜索框非空时对可见条目并发这两个端点
（`GET /v1/{kind}/files?name=` 列目录，`GET /v1/{kind}/file?name=&path=` 取正文 + `etag`），
按 `etag` 缓存正文、之后纯本地搜。**没有新端点** —— 客户端这条路上不依赖 `files` 之外的任何东西。
`files` 自己会跳过点开头的文件与 >512KB 的单文件，所以「某些文件搜不到」是引擎侧同一件事实，
客户端不另做过滤、也不在界面上解释成「搜不到就是没有」。


`GET /v1/trigger-projects`、`GET .../{files,file}`、`PUT .../file`、
`POST .../create|publish|validate|test|archive|restore|purge|category|categories|sync`、
`GET|PUT .../order`、`GET .../history`、`POST .../rollback`、
`GET .../{name}/preflight`。
请求/回包类型在 `triggers.rs`（`TriggerClient`），页面在 `triggers.rs`。

- 数据根是引擎那台机器的 `NOUS_TRIGGERS`（默认 `/opt/Nous-Trigger`），**不是**客户端路径；
  一个触发器 = 一个 cargo 项目目录，磁盘上的 `nous.json` / `Cargo.toml` / `src/main.rs` 是事实源。
- **保存 ≠ 发布**：`PUT file` 只落盘；`POST publish` 是同步长请求
  （`cargo check → cargo build → index.json → commit → push`），中途没有进度帧。
  失败回 **422 + `stage`**（`check|build|index|commit`），后面的步骤不跑、不提交。
- **publish / rollback 是同步长请求，客户端无总超时**（Desk#41）：`TriggerClient` 分两条通道 ——
  清单等短请求照旧挂总超时，publish / rollback 走 `long`（只 `connect_timeout(15s)` +
  `read_timeout(420s)` = 引擎 `BUILD_TIMEOUT` 180s/步 × 2 + 余量）。踩过：共用一个
  `timeout(30s)` 的 client 时，30 秒后 reqwest 掐连接、界面报「任务挂了」，而引擎还在跑、
  跑完照样 commit + push。**引擎同名互斥**（Nous#109）：正在发布中再打 publish / rollback →
  **409 + `stage:"lock"`**，界面展示成「正在发布，等这一趟跑完」，不是红错、不当失败。
- **`affected`（Nous#117，Desk#41 的补充）**：publish / rollback 回执里可带
  `affected:[{combo, params, reason}]` —— 发 v12 前引擎先说「谁会坏」（改参数面）。
  判定是**引擎算的**（publish / rollback 同一个函数），Desk 只渲染
  （`trigger_refs::impact` + `impact_table` 一处实现，发布回执 / 回滚回执 / 回滚确认屏三处用）。
  **字段缺席 = `None`**（老引擎 / 117 未落地）→ 这一节不画；`[]` = 引擎明确说没人受影响。
  两者不许混。`affected: null`（组合根没装配，判不了）也是 `None` —— **不许画成「没人坏」**。
- `base` 是保存的并发闸：它等于上次读到的 `etag`，不符 → **409**，盘上不动。
- `sync` 只提交词表 / 清单（`categories.json`、`index.json`、各 `nous.json`），不碰 `.rs`。
- 与 `GET /v1/triggers`（定义 + 调度 + 点火账）是**两层**：那边是库里的行，这边是盘上的项目。
- **排序**：`order.json`（`{"v":1,"order":[...]}`）在触发器仓根，和 `categories.json` 同级。
  `GET .../order` 回**生效顺序**（`{"order":[...]}`，盘上不存在的名字已滤掉、没进表的名字按名字补在后面）；
  `PUT .../order`（body `{order:[...]}`）整段写盘，回包同 `GET`。两条都**不提交 git** ——
  和 `category` 一样等 `POST .../sync`/`publish` 一起提交，所以拖完一次要在「提交并推送」里落一次。
  `GET /v1/trigger-projects` 的 `triggers` 顺序就是这个顺序（引擎已排好，客户端**不许**再排一次）。
- **发布历史 / 回滚**（Desk#36，引擎半边 Nous#107）：`GET .../history?name=<name>` →
  `{"history":[{version, commit, time, summary}]}`（从新到旧，引擎排好，不重排）；
  `POST .../rollback`（body `{name, toVersion, requestId}`）→ 与 `publish` **同形状**的回执。
  名字走 query / body，**不**做 `/:name/history` 路径段（与 `publish`/`archive` 同款拓扑）。
  `requestId` 必填、是幂等锚（语义照 pin：重放同一串回第一次的回执，证据看 `version` 不看 `changed`）。
  错误：`toVersion` 不存在 → **404**；该触发器正在发布中 → **409 + `stage:"lock"`**（Nous#109 的 busy 锁）；都不许当成功。
  回滚本身也是同步长请求（复用发布那五步），超时口径同 `publish`（Desk#41）：同走无总超时的 `long` 通道。
- **历史条目的参数快照**（Desk#37，功能 7 ④）：条目上可能带 `params`（参数快照：
  `[{name,...}]` 或 `["name"]` 两种形态都认）。客户端拿**相邻两条**相减得出
  `+1 参数` / `−1 参数`（机器算，不靠 summary 人写）—— 这是客户端唯一自己算的 diff，
  相减的两边都是引擎给的快照；**缺快照就不画那一行，参数没变也不画**，不编 `+0/−0`。
  条目还可能带 `files`（`["src/main.rs",…]`），回滚确认屏的「N 个文件回到旧版本」
  直接用它，客户端不去猜哪些文件会变。
- **历史条目的 `version` 数字 / 字符串都收**（`12` / `"12"` / `"v12"`）：清单那格
  `triggers[].version` 是字符串，引擎哪天把历史也对齐成字符串，硬绑 `i64` 会让整条
  history 解析失败、详情页那一节静默收起。认不出整数（`"0.1.0"`）才报错 —— 不静默折 0。
- **影响面是引擎的**：确认屏上「谁会被覆盖、哪个参数会没、几个文件要回」全部来自
  回包字段；客户端只把字段拼成句子。哪天后端能算「哪些调用方会坏」（Nous#117 的
  `affected`），那是引擎的事 —— Desk 不自己比调用方参数。

#### 触发器引用面 `templateRef` / `firesAllowedBy` / `preflight`（Desk#69，引擎半边 Nous#117）

```
GET /v1/trigger-projects            → triggers[].templateRef / firesAllowedBy（老回包没有照收）
GET /v1/trigger-projects/{name}/preflight
→ { name, affected: [{ combo, params, reason }] | null }
```

- **正向两格**（在**既有**清单回包上加）：
  - `templateRef`：`{ "kind": "preset", "ref": "nightly" }` 或 `null`。`ref` 是关键字，
    客户端字段名 `ref_name` + serde `rename`；`kind` 不做封闭词表（引擎以后多一种也别炸）。
  - `firesAllowedBy`：**字符串数组**，形状 `"<kind>:<id>"`（`["system:cron","human:joe"]`），
    顺序即定义里的顺序。客户端**不解析、不排序、不去重** —— 只按 `:` 前那一截上色。
  - 两格都 `#[serde(default)]`：老引擎缺字段 → `None` / `[]`，界面说「引用信息引擎没给」。
- **反向清单不新增端点**：拿既有 `GET /v1/combos/{section}` 的 `trigger` 字段投影
  （`trigger == 本触发器 code`，逐字相等）。**纯投影**：不算状态、不缓存过滤结果；
  `enabled` / `problem` 是引擎算的，原样显示；**关着的、坏了的组合照样列** —— 删/改这个触发器
  之前要知道。缓存的是整份 combos 回包，清单刷新（发布 / 回滚 / 归档）时作废重拉。
- **`preflight` 是只读的发布前问话**：名字走**路径段**（不是 `?name=`），引擎拿 HEAD 里那版
  `nous.json` 与盘上草稿比，先说这次改动会弄坏谁；判据与 `rollback` 回执里的 `affected` 同一个函数。
  **Desk 在点「发布…」那一刻调它**（代码层发布检查单打开时），把「谁受影响」画在**确认之前**；
  失败 / 老内核 404 → 静默跳过那一节，发布照常，不因为没有这一节而拦人。
  工程不存在 → **404**；`params` 读不出来 → **400**（判不了就别说「没人坏」）；
  组合根没装配 → 回包里 `affected: null`（客户端写「引擎判不了」，**不是**「没人受影响」）。
  发布检查单那一节的判定**回执优先**（那一趟已经算过），回执里没有 `affected` 才看这份问话。
- **回滚确认屏拿不到 `affected`**：引擎在回滚动作里才算（回执才有），所以那一屏的
  「谁受影响」表用**同一份反向清单**渲染，第三列说组合**现在**的引擎判定，并注明
  「回滚后会坏谁，引擎在回包 `affected` 里说。Desk 不算 diff」。反向清单还没拉到
  （combos 没回来 / 拉失败）时那一格写「组合名单还没拿到」，**不**拿空表冒充「没人用」。
- **能力面归属**：`GET/PATCH /v1/combos/*` 在 `capability::feature_for_path` 里归
  **`Feature::Triggers`**（引用层是触发器页的一部分），Combos 页自己的入口仍按
  `combos` 模块判定（`feature_enabled` → `gate`，不看路径归属）。两边分开才不会
  「组合模块没声明」把触发器页的引用层整块灰掉。

#### 清单校验 `POST /v1/trigger-projects/validate`（Desk#66，引擎半边 Nous#115）

```
body  { name, manifest }        // manifest 是**草稿**：对象或原文串，原样透传
→     { ok, issues: [ { field, problem, line } ] }
```

- **与 `publish` 平级**，不是 `/publish/validate`；只读校验，毫秒级，不落盘不编译。
- `manifest` 传**原文串**时引擎按原文算行号（`line` 1 起）—— 编辑器要行内标红，所以 Desk
  传 `Value::String(Textarea 里的文本)`，**客户端不解析 JSON、不算行号**。传对象时引擎
  一律按第 1 行报。
- `ok` 是引擎算的那一个布尔（= `issues` 为空），客户端不重算 —— 两边算法分家就会出现
  「chip 说没错、引擎发布时拦下」。
- `issues[]` 未知字段（将来加 `severity` 之类）用 `extra` 收着透传；回包顶层同理。
- **老内核没有这条端点 → 404**：`TriggerClient::validate` 保持 `Err`，**不许折成
  `Ok(issues:[])`** —— 那等于告诉界面「清单没问题」。Desk 侧据此**静默降级**：不标红、
  不拦保存、chip 不挂，编辑器零变化。
- 校验**只管清单层**（跟发布同一份 `validate_manifest` 判据）；编译诊断不做 —— 那是
  `publish`（分钟级）和沙箱试跑（`test`，秒级）的活，不是「保存前」能付的延迟。
- Desk 侧交互（`decisions.md` 2026-12-04 钉死，demo C）：编辑停顿 **500ms 防抖**（只对
  `nous.json`）+ 保存前强制一次；坏行 **gutter 红点**（编辑态 `Textarea` 不支持行内着色）
  / 淡红底 + 行尾气泡（只读回看）；头部 chip `N 错` / `校验中` / `清单没问题`；红态点保存
  **不发 PUT**，notice 说「清单不合法，先修 N 处（发布也会拦）」。

#### 试跑 `POST /v1/trigger-projects/test`（Desk#40，引擎半边 Nous#108）

```
body  { name, event, params }        // event 是对象；params 是名 → 值
→     { ok, exitCode, stdout, stderr, result, elapsedMs }
```

- **跑的是工作区那一版，不是 HEAD** —— 所以发布前能先问一句「改完会怎样」。不落盘、
  不提交、不触发真事件；产物真跑，第一次可能还要编译，所以走 `publish` 那条
  **无总超时的 `long` 通道**（只掐连不上和一直不来数据）。
- **产物自己失败是 200 + `ok:false`**：那是「跑完了、它退了非 0」这个**结果**，不是协议错。
  客户端拿它当成功解析（`stdout` / `stderr` / `exitCode` 都在回包里），红盒由 `ok` 决定，
  不拿 `exitCode == 0` 再算一遍（两处各算一次就会出现「绿勾 + exit 2」）。
- `result` 是产物打印的服务端结果（JSON）。**字段缺席 / `null` 都是 `None`** → 界面不画
  RESULT 盒；`Some({})` 会画一个空对象（那是引擎明确给了一个空结果，两者不许混）。
- 错误只有两类，都是 `Err`、原文透出、不美化：
  - trigger 不存在 → **404**；
  - 同名触发器正在发布 → **409 + `stage:"lock"`**（Nous#109 的 busy 锁）。
- `event` 的**本地**校验只有一条：必须是一个 JSON 对象（不然请求发不出去）。`type` 合不
  合法、`params` 必填 / 类型 / 枚举对不对，全在引擎 —— 试跑本来就是去问它「这样传对不对」。
- 未知字段（回包顶层与将来加的格）用 `extra` 收着透传；不加 `deny_unknown_fields`。
- Desk 侧交互（`decisions.md` 2026-12-04 钉死，demo C）：详情头「试跑 ›」→ 820px 宽层
  （`top(56)`，与代码 / 流水同一交互位）；左栏事件 JSON + 参数取值 + 运行常驻（不折叠），
  右栏 STDOUT / STDERR / RESULT 常驻；头部副标题写死「工作区版（不是 HEAD）」；跑中只
  脉动 + 「已用 Ns」，**不装进度帧**（引擎一次跑完才回话）。

#### 触发流水 `GET /v1/triggers/{code}/fires`（Desk#65，引擎半边 Nous#114）

```
?limit=&since=            // limit 默认 50、上限 1000；since 是 fire_at 游标
→ { code,
    counts: { done, skipped, orphaned, pending },
    fires: [ { fireAt, state, firedBy, event, params, note,
               requestId, paramsTruncated } ] }
```

- **老路径、新回包**：`GET /v1/triggers/{code}/fires` 从 #58 就在（定义面那一层，
  **不是** `/v1/trigger-projects/*`）。Nous#114 在**同一路径**上补了三列 + 游标 + 计数，
  所以 `CLIENT_PATHS` / 活路由表都不新增路径，只扩回包。`{code}` 是路径段、不是 query。
- **`since` 是 `fire_at` 的严格上界**（`fire_at < since`），不是 offset：翻页期间账本还在长
  （新触发不断插到最前面），offset 会让第二页漏行或重复。客户端拿**已拉到的最旧那一行**
  的 `fire_at` 当游标，原样带回去；第一页不发这个键（发 `since=0` 会被当成「比 0 小」翻出空页）。
- **`counts` 是整本账**（引擎一次 `GROUP BY`），**不随游标缩水**：否则「共 N 条」会跟着
  翻页变，读的人没法判断翻到头了没有。客户端**不重数** —— 这一页只有 20 行，数出来的数
  会跟「共 N 条」打架。
- **老引擎（#114 之前）回 null 照收**：`firedBy` / `event` / `params` 全 `Option`，
  `counts` 缺省全 0。账本半空的触发器照常显示，列里是 `—`，不灰层、不炸。
- `params` 是**引擎落库的 JSON 原文串**（不是对象）：客户端原样显示，不解析、不美化 ——
  排障要的是引擎当时收到的那一份。`paramsTruncated` 恒在：`true` = 落库时砍过尾巴
  （只有前 4KB）；**`false` 不等于「没参数」**，那看 `params` 是不是 null。
- **404（code 不存在）→ `Err` 原文**：不许折成空账本 —— 那等于告诉人「这触发器还没被敲过」。
  Desk 侧第一页失败整层说原文（带「重新拉一次」），翻页失败只丢这一页、已有行留着。
- Desk 侧交互（`decisions.md` 2026-12-04 钉死，demo E）：详情面板只留**一行概要**
  （`最近 14:32 · webhook:github · 成` / `坏了 N 条`）+ 打开 820px 宽层；层里 FireCounts 四格
  + 筛选段（全部/失败/跳过）+ **六列真表格**（状态/时间/谁/事件/参数/结果）+ **点行就地展开**
  （完整事件、参数整段、note 原文红、requestId）+ 底部 `since` 游标「再拉更早 20 条」。
  卡片脚那行「流水 N 条 · 坏 M」只在**清单回包带 `counts`** 时画（没有就不画，不猜）。

### 统计 / 默认 / 选择 / 文档（客户端在用，字段合同在正文或协议层）

| 方法 | 路径 | 形状来源 |
|---|---|---|
| `GET` | `/v1/stats/{usage,tasks,db}` | `console.rs` 的 `Stats*`；Desk#12 已接，六屏原样画 |
| `PUT` | `/v1/default` | `client.rs` + `settings.rs`；端点级 `capability::endpoint_enabled` 门控 |
| `POST` | `/v1/selection` | `client.rs` + `app.rs`；远端同步不回环 |
| `GET` / `PUT` / `POST` | `/v1/documents/{kind}[/{section}/{name}]` 及其 rename/publish/reload/validate/history/pending | `documents.rs` 的 `DocumentClient`，12 条详见上文「documents 一族」 |
| `POST` | `/v1/trigger-projects` 写族 | 见上一节；`sync` 也在此列 |

这些端点在 `dead_paths.rs` / `ENGINE_ROUTES` 里逐个登记；`GET /v1/_routes` 的夹具是唯一外部证据。

### 其余（6）

| 方法 | 路径 | 备注 |
|---|---|---|
| `GET` | `/v1/combos/{section}` | 组合清单。**段只有一个值：`Ultimate-Template`**（`Session-Template` 的条目是「开一条会话用什么」，不是组合；传它会 `400`）。回 `{ combos: [{ name, trigger, params, session, enabled, problem, version }] }`；`enabled` / `problem` 由引擎算，`version` 是下面 `PATCH` 的 `If-Match` 料。Desk#69 起它还是**触发器引用层的反向数据源**（按 `trigger` 投影出「谁钉着这个触发器」），该路径在能力面上归 `Feature::Triggers` |
| `PATCH` | `/v1/combos/{section}/{name}` | 只翻 `{enabled}`，必带 `If-Match` + `requestId`；回包是**平铺的一条**（不是 `{combo:{…}}`），带新 `version` |
| `GET` | `/v1/extensions` | **不是空清单**（0.1.9 起 `#81` 已解冻）。回 `{ items: [{name, version, kind, category, summary, loaded, pid, state, error}] }`；`kind` 是装载形态（`native` / `legacy-js` / `invalid` / `absent`），**不是分类**（`absent` = 装过又卸了，目录在 `<data>/extend-trash`，这条只为了让「安装」有个入口）。旧形状（`catalog` / `builtin` / `variants` / `archived`）新引擎不再回，客户端只在 `items` 为空时兜底 |
| `GET` | `/v1/triggers` | 定义面的观测清单（`code` / `nextFireAt` / `lastFire` / `counts`）+ 点火账；盘上项目面见上一节。每条上的 `counts`（`{done,skipped,orphaned,pending}`）**有就画卡片脚那行「流水 N 条 · 坏 M」，没有就不画**（Desk#65） |
| `POST` | `/v1/selection` | 写当前选择（板 / 机器 / 模型） |
| `GET` | `/v1/fs/dirs` | 列的是 **引擎那台机器**的目录，不是客户端的 |

> 旧的 `GET /v1/combos`（不带段）与 `POST /v1/combos/:name/enable|disable` 在 Nous 0.1.7
> 已取消 —— 前者会 **404**，后者压根没路由。`enabled` 是一个字段，不是两个动作。

### GET /v1/extensions —— 扩展清单（0.1.9 起是运行时观测，不是仓库投影）

```jsonc
{ "items": [ { "name": "nous", "version": "0.1.0",
                "kind": "native",        // native | legacy-js | invalid
                "category": "工具",      // 清单里的，一个字符串（不是数组）
                "summary": "…",
                "loaded": true,           // 清单读进来了并装载过（≠ 进程现在活着）
                "pid": 4821,
                "state": "running",      // running | crashed | disabled | …
                "error": null,
                "draft": 2 } ] }     // 盘上 vs 已发布差异数；0 / 缺失 = 没草稿（Desk#44）
```

- **`kind` 说的是装载形态，不是分类。** 0.1.8 及以前这里塞的是清单的 `category`，
  同一份响应里 `kind` 与 `category` 是同一个值 —— 客户端照它画分类树就会把
  「原生 / 老 JS / 不合法」三件事画成类别。分类看 `category`。
- **`legacy-js` = TS 时代（`qrd3wh`）的 `index.js` + `defineExtension` 插件。**
  新运行时只 `spawn` 原生产物（协议握手 + `artifacts/`），JS 没有解释器；这不是「改
  JSON 就能修」，是**整个装载形态换了一代**。引擎在这类清单的 `error` 里明说「需按
  nous-ext-sdk 重写」，客户端照原话显示，别自己编。
- **没有 `catalog` / `builtin` / `variants` / `archived` 了。** 新清单就是「源码根下一个
  目录一条」：内置三条现在也是盘上目录，归档在 `.archive/`（点开头，扫描排除）。
  客户端只在 `items` 为空（旧引擎）时回退到那七份投影。
- **`core: true` = 核心三条**（`nous` / `skills` / `prompts`）：`uninstall` 会 403。
  以前这条事实只活在 403 的文案里，界面只能等用户点一次才知道。
- **装 / 卸仍是两个端点**：`POST /v1/extensions/{install,uninstall}`（body `{name}`），
  核心三条卸载 403 —— 原话照登。装完 / 卸完要显式喊一次
  `POST /v1/extensions/reload`（`{reloaded:[…]}`）：注册表重装是引擎的动作，
  不喊就是「页面说装着、会话里没有」。
- **类别词表**：`GET /v1/extensions/categories` → `{categories:[…]}`。类别树用它，
  不要从 `items[].category` 凑 —— 一个类别下暂时没条目时，凑出来的树会把它弄丢。
- **词表写面**（0.1.18 起客户端在用）：`POST /v1/extensions/categories`，body
  `{op:"add"|"rename"|"remove", name, to?}` → `{categories, affected}`。
  `rename` / `remove` **会连带改写**所有挂着它的扩展的 `nous.json.category`
  （`affected` 就是被改写的那几个名字），所以删词条是不可逆的宽操作，界面要过确认层。
  `add` 幂等（重复加不会长两条）；`rename` 没有 `to`、名字不在词表里都回 400。
  与 `POST /v1/extensions/category`（`{name, category}`，改**一条**扩展挂哪个类别）
  不是一回事，别混。
- **垃圾站**（0.1.18 起客户端在用）：`uninstall` 只是把源码目录 `rename` 进
  `<data>/extend-trash/<name>-<epochms>/`，**目录还在**。所以有两件事要做：
  - `GET /v1/extensions/trash` → `{items:[{name, entry, trashed_at, has_manifest, dir}]}`，
    `entry` 是目录名（`name` 由引擎从它切好），新的在前。**不列出来，「卸载」和「扔掉」
    在界面上就是同一个按钮。**
  - `POST /v1/extensions/trash/purge`，body `{entry}` → `{entry, removed}`，不可逆。
    按 `entry` 删而不是按 `name`：同一扩展卸载过几次就有几份，按名字删会一次铲光。
  - 删除名单（私库根的 `deleted-extensions.json`）**不因为 purge 改变**：
    purge 之后想装回来只能从 HEAD 来（垃圾站那份没了），装不回来时引擎回 400。
- **变体 / 归档在私库面上**（`/v1/repos/extend/*`，与技能同一套）：
  `GET variants` → `{v, variants:{extend:{<id>:{root,branch}}}}` —— **族名就是私库名**
  （`skills` / `extend`）。Nous 0.1.12 之前这里是 `skill` / `extension`，客户端照路径名
  读 `variants.extend` 永远读不到内核写的那条（页面一片空，像「没有变体」）；
  `GET archive` → `{items:[{name}]}`（`.archive/` 只有名字，没有清单）；
  写面 `POST {archive,restore,purge}`。**注意仓名是 `extend`，不是 `extensions`** ——
  拿文件面的 `extensions` 去拼仓级路径只会 404，而 404 长得像「没有这东西」。
- **变体自己的三条**（0.1.9 起就有，Desk 0.9.12 才接上）：
  `POST variants/unbind`（body `{id}`，只划掉绑定，工作树与分支留着）、
  `POST variants/publish`（body `{id, message, requestId?}`，把变体分支推远端）、
  `POST variants/prune`（body `{id, force}`，删工作树与分支；有没合的提交时回 `unmerged`
  列表并拒绝，`force:true` 才真删 —— 客户端不替人强推）。
  另有 `variants/bind`（`{id, paths}`）与 `variants/branch`（`{id, branch}`）没接：
  前者要选路径、后者要填新分支名，都得先有输入框。
- **引用扫描（Desk#42）**：`GET /v1/extensions/refs?name=<name>` →
  `{refs:[{kind, name, detail}]}`。`kind` 只有 `trigger` / `session` 两档（多给一档时 UI
  按未知档降级成普通行，不让整段解析失败）；`detail` 是给人看的一句话（触发器周期 / 会话日期）。
  **404 = 「不知道」**（没装 / 已归档 / 老引擎）：整段不出现、不画红；**空数组 = 明确没人用**，
  画一句「卸载是干净动作」。未知字段透传。
- **只读探针（Desk#43）**：`POST /v1/extensions/probe`（body `{name}`）→
  `{ok, elapsedMs, steps:[{step, ok, detail}]}`。五步封闭取值 `manifest → spawn → handshake →
  invoke → teardown`，**失败即停**（后面的步骤不出现）、`detail` 原文照登。引擎一次回话、无进度帧；
  非 2xx（如 409 同名在跑）按 `{error}` 原文透出，不包装。
- **管理面**：`create` / `duplicate` / `category` 见 `crates/nous/server/src/ext_admin.rs`。
  Desk 当前只用到 `items`、类别词表、装 / 卸、`reload`、引用扫描、只读探针与私库面的归档 / 变体读。
- **`GET /v1/repos/{repo}/archive` 四个仓共用**（`presets` / `skills` / `prompts` / `extend`，
  0.1.10 新增）：返回 `.archive/` 下的目录名。写面（`archive` / `restore` / `purge`）
  一直在，缺的就是这条读 —— 没有它，「归档」等于「再也看不见」。
  - 写面 body 是 **`{name, request_id}`（snake_case）**：`nous_repo::routes::NameBody` 没有
    `rename_all`，发驼峰 `requestId` 会被 serde 静默忽略（锚白带、重放真的重跑一次）。
    Desk#68 的批量就是**并发 N 次这两条**（没有批量端点），每条一个 `request_id`。
  - 「从垃圾站恢复」走的是另一条：`POST /v1/extensions/install`（`data/extend-trash/` 里那份），
    与 `.archive/` 的 `restore` 不是一件事；装完要显式喊一次 `POST /v1/extensions/reload`。
- **仓片（Desk#23）：`GET /v1/repos/{repo}/status` + `GET /v1/repos/{repo}/pending`**
  （`repo` = `skills` / `prompts` / `extend`，三个内容仓共用）。
  - `status` → `{root, head, branch, ahead, behind, dirty, locked}`。**`remote` 是软依赖**：
    内核补上才有；缺字段 = 没远端 = 客户端不画 ↗。`head` / `branch` 可能是 `null`。
  - `pending` → `{units:[{name, state, aheadCommits, paths}]}`，按**顶层目录 / 文件**分组。
    `state` ∈ `tracked` / `untracked` / `unpushed`。「N 处待发布」用它数；扩展要扣仓级文件
    （`artifacts/`、`deleted-extensions.json`、`categories.json`、`index.json`，见
    `nous-engine::resource::REPO_LEVEL_NAMES`）。
  - 客户端类型：`nous-engine::resource::{RepoStatus, RepoPending, RepoPendingUnit}`（未知字段透传）。

**规矩**：往这张表里加一条 = 客户端多了一处没有字段合同的调用。要么先在本文件写清形状，
要么确认它是整包转发并且在 `types.rs` 里有类型 —— 两者都没有的话，别加。
