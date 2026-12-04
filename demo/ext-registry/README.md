# Desk-A9 · 扩展注册表（v4：六个摆法 + 现状对照）· demo

**打开**：`/opt/NousDesk-a9/demo/ext-registry/preview.html`（单文件、无外链、双击就开）。

窗口在**第一屏**整块可见；讲解、对比、标注全部在窗口**下面**，界面里只剩用户会看见的东西。

## A9 是什么：三个插槽，不是一页

扩展页在桌面端早就存在 = **资源页的第三个段**（`Section::Extensions`）。骨架照
`crates/nousdesk/src/resources.rs::render` 一比一画，**一份都没改**：图标条 58 → 类别树
`PRESET_TREE_W 248` → 列表 300 → 详情。A9 只往里加三个东西：

| 插槽 | 落在哪 | 现状 |
|---|---|---|
| ① 详情里的**诊断块** | `resources.rs::ext_capability_block` | 已落（v1 的「方案 A」），本 demo 挑的就是它的形状 |
| ② 树里两行：**需重编 / 已停止** | `resources.rs::render_tree` 的状态组 | 「需重编」已落；「已停止」是本次建议（见下 bug） |
| ③ **⋯ → 重载注册表** | `resources.rs::more_btn` / `resource_ext_reload` | 已落；reload 后 `refresh_capabilities` 重探一次，Desk 不重启 |

判定单点在 `capability.rs`（`extension_protocol_compatible` 判**相等**，PROTOCOL 4 不向下兼容），
UI 只消费结论；`state / pid / loaded`（进程层）与 `protocol` / 兼容（定义层）并排，谁也不冒充谁。

## 七个摆法（这是 v4 的主体）

同一个窗口、同一份数据，只换「诊断块」的形状：

| 案 | 名字 | 一句话 | 代价 |
|---|---|---|---|
| 01 | **一行结论** | 只说一句话，细节点「诊断」展开 | 多一次点击 |
| 02 | **状态条** | 进程 / 协议 / 生效 三格并列 | 占一条通栏，五五开的字被拉散 |
| 03 | **两行表** | 四个事实，两列两行，没有外框 | 没有「结论」，要靠颜色读 |
| 04 | **右侧诊断栏** | 正文只留摘要与既有段，事实贴右 | 窄窗要收；sticky 依赖滚动容器 |
| 05 | **只在出问题时出现** | 正常扩展一行都不画，需重编 / 崩溃才出横幅 | 正常时看不到「它到底生效没」 |
| 06 | **三行摘要卡** | 定义 / 进程 / 生效 各一行，像一张名片 | 多一个外框，密度略高 |
| 07 | **真实 Desk（现状）** | 照 `resources.rs` / `theme.rs` 一比一还原现在这一页 | 它就是尺子，不是候选 |

**案 07 是本次新加的对照**，数值全部取真实常量，不是"感觉像"：

| 部位 | 来源 |
|---|---|
| 图标条 60 / 40×40 方钮 / 22px 图标 / gap 6 / py 10 | `app.rs::render_icon_bar` / `tab_button`，图标用 `rail_icons.rs` 里那 6 份**原 SVG** |
| 段 pill `flex1 py7 fs12`、scope 实心 accent、类别行 `px10 py5 fs12`、垃圾站单开一行 | `resources.rs::render_tree` / `seg_btn` / `scope_btn` / `cat_row` |
| 列表 `px12 py8` + hairline、名字 12.5、档位 chip 10（草稿时 chip 换成「N 处待发布 ›」）、摘要 11 | `row_btn` / `ExtKind::label` / `pending_link_label` |
| 仓片：28 方框 GitHub mark（原 SVG）+ 仓名 12.5 + `分支 · N 处待发布` mono 10 + 路径条 | `repo_plaque` |
| 详情：标题 17 + `扩展:名字` 11.5 + 动作 28 高 7 圆角、kv 12 / 标签 56、`能力 / 协议` 五条、灰底一句话说明 | `render_detail` / `detail_kv` / `note_line` / `ext_capability_block` |
| 发布历史 / 引用 / 探针（含「探针（ext-probe，只读 · 不进会话记录）」、log mono 11/18） | `ext_history::render_section` / `render_ext_refs` / `render_ext_probe_card` |
| 档位叫法：启用中 / 本机没装 / 加载失败 / 内置 / 变体 / 已归档 / 待重写（旧 JS）/ 需重编（协议不兼容） | `ExtKind::label` 逐字 |
| 动作集合：`编辑`(accent) + `改类别` + `卸载/安装` + `归档`，已归档给 `恢复/真删`，内置只有 `编辑`，旧 JS 一个都没有 | `render_detail` 的 `file_backed` / `can_archive` 分支 |

**它替你把现状的毛病放大给人看**：档位没有「已停止」→ 手动停止显示「加载失败 / 进程层故障」；
详情里没有彩色档位 chip（只有副标题 `扩展:名字` + 「归属」kv）；说明文字铺成灰底三行。

另外两轴：**皮**（浅 / 深）、**密度**（紧凑 / 标准 / 宽松）—— 深色与紧凑是看它会不会散架。
（案 07 自带一套色板作用域，深色下不会出现半深半浅；皮开关对它**有效**。）

八个镜头（窗口下方按钮，或按 `1`–`8`）：需重编 / 进程崩溃 / 手动停止 / 协议未声明 /
旧 JS / 老内核 P3 / 已归档 / reload 后。

## v3 为什么被否，这一版怎么改

| v3 的问题 | v4 的改法 |
|---|---|
| 窗口从 753px 才开始，讲解比 demo 还大 | 窗口进第一屏（`height: calc(100vh - 214px)`），四张说明卡在下面 |
| 把评审标注画进了 UI（红角标「现状误判 / 反面示例」、`<b>骨架说明</b>`、出处小字） | 全部搬出窗口；界面只有用户会看到的东西 |
| 详情一屏六块平级，密度糊在一起 | 诊断并成**一块**（六案选一），历史 / 引用 / 探针照旧 |
| 颜色乱：绿 + 琥珀 + 红 + 灰满地 | 只剩三种用途：accent=活着且生效，amber=有路可走，danger=真坏了 / 真停错 |
| 只有 A/B 两个位置可选 | 六个真·不同做法 + **现状对照** + 皮 + 密度 |

## 顺手抓到一个真 bug（与摆法无关）

**手动停止被写成「加载失败」。** `ext_rows`（`resources.rs:851-869`）只把
`state == Some("running")` 判成 `ExtKind::On`，**其余一律 `Failed`**。于是
`state=disabled`、没有 `error` 的「我按了停止」，在界面里是「加载失败」+「进程层故障」。

建议：`Failed` 拆成**崩溃（有 error）**与**已停止（无 error）**两档，后者灰、文案「已停止」、
主按钮「启动」。demo 里按这个建议画（`kindOf()` 的 `disabled → stopped`），镜头 3 是现场。
**这条要单独开票**，别混进 A9。

## 数据出处

- caps：`crates/nous-engine/tests/fixtures/agent/capabilities-agent.json`（0.1.50 / `extensions.protocol=4` /
  `stateDocument=pi.ext` / `reload` / `probe` / `registryRefresh=reload`）。
- 扩展名与状态：`GET /v1/extensions` 的 `items[]` 夹具。
- 「需重编」文案逐字取 `capability.rs::extension_rebuild_reason`；崩溃、安装失败保留引擎原文。
- 骨架：`resources.rs`（树 248 / 列表 300 / 段 pill / scope / `⋯` 菜单 / `scrim` 浮层）。

## 内核侧依赖

无新端点：`GET /v1/extensions`（新增 `items[].protocol` / `state` / `pid` / `loaded`）、
`POST /v1/extensions/reload`、`GET /v1/capabilities`、`POST /v1/extensions/probe`。

## 挑完之后

四处（现在是六案 + 树行 + reload 反馈）定案后写进 `decisions.md`，再动 Rust。
**「已停止」那条建议单独开票**。