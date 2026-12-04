# Desk-A9 · 扩展注册表（落在「资源 → 扩展」段上）· v3 重做

**打开**：`preview.html`（单文件、无外链、数据内嵌，双击就开）。右上「镜头」跳 9 个场景，
窗口里能真的点：选行 / 切段 / `⋯ → 重载` / 跑探针 / 切内核 P4 / P3 / 树里按状态筛。
`preview.html#5` 这类深链接直接落到某个镜头。

## 为什么重做（v2 → v3）

v2（十案）把 A9 画在**「图标条 → 设置页左轨 → 内容区」**这副**新造**的骨架上。这个骨架
在 `crates/nousdesk/src/` 里**不存在**：

- 扩展不是一个「设置页」，它在**资源页的第三个段**（`Section::Extensions`）。
- v2 丢掉的真页导航：段 pill（技能 / 提示词 / 扩展）、系统 / 类别 scope、类别树。
- v2 没地方挂的真页既有能力：批量选择（Desk#68）、发布历史（Desk#67）、引用段（Desk#42）、
  探针卡（Desk#43）、垃圾站、`⋯` 菜单、`scrim` 浮层。
- 上线那天，v2 挑出来的东西还得**再翻译一遍**成 `resources.rs` 的三栏 —— 那份翻译没人 review 过。

**v3 的判断**：A9 不是一页，是**三个插槽**。

| 插槽 | 落在哪 | 谁已经在用 |
|---|---|---|
| 详情「能力 / 协议」块 | `resources.rs::ext_capability_block` | 详情正文中间，历史段之前 |
| 树里「需重编」一行 | `resources.rs::render_tree`（状态组） | 已有「启用中 / 加载失败 / 内置 / 已归档」 |
| `⋯ → 重载` | `resources.rs::more_btn` / `resource_ext_reload` | 0.9.27 起就是这个菜单，A9 只给它接到 caps 重探 |

所以窗口是**照 `resources.rs::render` 一比一画的**：图标条 `60` → 类别树 `PRESET_TREE_W 248`
→ 列表 `300` → 详情。demo 里没有任何「Rust 里没有的元素」。

## 六条主张（挑方案按这六条判，不按哪张图好看判）

1. **骨架不动** —— 不新开页、不加导航层。
2. **只加三个插槽** —— 其余段原样在场，证明没被挤掉。
3. **进程层与定义层分家** —— `state` / `pid` / `loaded` 与 `protocol` / 兼容并排，谁也不冒充谁（判据 2/3）。
4. **需重编是 amber 不是 danger** —— 「有路可走」与「坏了」一眼分得开。
5. **reload 是引擎动作，不是 Desk 重启** —— 唯一入口在段头 `⋯`，回来重探一次 caps，左下快照条亮一下就是证据（判据 4）。
6. **没声明就不猜** —— 任一边没写协议，兼容格写「—（引擎没声明，不猜）」。

## 待你挑的四处

| # | 摆法 | 一句话 |
|---|---|---|
| ① | **A 详情常驻「能力 / 协议」块**（当前按这个落地） / B 收进行尾 chip | A：判据 2/3 的核心动作「查这条到底算不算数」发生在详情；B 密度省但「为什么不兼容」要点进去才看得见（decisions 反悔点 1 已写迁移路径）。 |
| ② | **A 三种结论各说各的** / B 一句「不可用」（反面） | A：需重编 / 进程崩溃 / 装了没跑是三条不同的路，糊成一句用户不知道下一步。 |
| ③ | **A caps 快照条闪一下** / B 只有 toast | A：`reload → 重探 caps` 是判据 4 的可见证据，不是装饰。 |
| ④ | A 照现状 / **B 崩溃与「已停止」分档**（建议） | 现状 `ext_rows` 只把 `state == running` 判成 `On`，**其余全折成 `Failed`** —— 于是 `handle-demo`（手动停止、`state=disabled`、没有 error）被写成「加载失败」+「进程层故障」。④-A 把这个误判标红在原处，④-B 建议把 `Failed` 拆成「崩溃（有 error）」与「已停止（无 error）」两档。**这是这次重做顺手抓到的一条真 bug**（`resources.rs:851-869` 那串判档），挑完单独开票。 |

## 镜头（9 个，同一份数据）

1. **需重编** `nameplate`：`pid 4844` 活着 + `PROTOCOL 3` 不兼容 —— 两层正交的招牌场景。
2. **进程崩溃** `weather`：错误原文照登（`spawn: read …/weather.json: No such file or directory`）。
3. **手动停止** `handle-demo`：`state=disabled` —— ④ 那条误判的现场（现状显示「加载失败」）。
4. **协议未声明** `silent-one`：兼容格「—（不猜）」，`kind` 仍是启用中。
5. **reload 前后**：pid 变、`section-demo` 生效数 `0/1 → 1/1`、caps 快照条亮一下。
6. **旧 JS** `legacy-js`：待重写，不是「坏了」。
7. **探针挂在 spawn**：五步逐行，失败即停、原文照登。
8. **老内核 P3**：单点判定翻面 —— P4 的条目全变「需重编」（相等判定，不向下兼容）。
9. **树里按状态筛**「需重编」：A9 在树上**只加这一行**。

## 数据出处

- caps：`crates/nous-engine/tests/fixtures/agent/capabilities-agent.json`（0.1.50，`extensions.protocol=4`，
  `stateDocument=pi.ext`，`reload` / `probe` / `registryRefresh=reload`）。
- 扩展名与状态：`GET /v1/extensions` 的 `items[]` 夹具。
- 「需重编」文案逐字取 `capability.rs::extension_rebuild_reason`；崩溃与安装失败保留引擎原文，客户端不另编一句。
- 骨架：`crates/nousdesk/src/resources.rs`（树 248 / 列表 300 / 段 pill / scope / `⋯` 菜单 / `scrim` 浮层）。

## 内核侧依赖

无新端点。A9 用的都是既有的：`GET /v1/extensions`（新增 `items[].protocol` / `state` / `pid` / `loaded`）、
`POST /v1/extensions/reload`、`GET /v1/capabilities`、`POST /v1/extensions/probe`。

## 键盘

`1–9` 跳镜头，`Esc` 关 `⋯` 菜单。