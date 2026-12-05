# Desk-A6R（#92）· 挑选式上下文管理 —— 十方案 demo

**交付物：`preview.html`（单文件，双击即开）**。无外网字体、无打包、无端口。

```
demo/desk-a6r-selective/preview.html          ← 双击这个
```

## 想让人挑什么

十套**操作面**（同一份引擎状态机、同一份会话数据、同一套四栏骨架 56 / 253 / 240 / 余下）：

| # | 方案 | 一句话 |
|---|---|---|
| 01 | 目录勾选 | 目录列进入勾选模式，底部一条批量条 |
| 02 | 正文勾选 | 勾选发生在气泡上，浮动批量条跟随 |
| 03 | 可见性开关 | 每轮一个眼睛，点即生效（不暂存） |
| 04 | 上下文清单 | 右侧常驻「模型将看到什么」，从清单里移除 |
| 05 | 范围选取 | 点起点、点终点，一次排除连续一段 |
| 06 | 暂存托盘 | 选择先进托盘，看清 token 差再一次性提交 |
| 07 | 命令面板 | 键盘优先：/context 面板里空格勾、回车提交 |
| 08 | 封存段 | 灰段就是可折叠的封存堆，按成因分堆 |
| 09 | 对照分屏 | 左「历史全量」、右「模型上下文」，点左边从右边消失 |
| 10 | 排除收件箱 | 已排除的进收件箱批量恢复；目录原位置留灰带 |

十套都演示：单条 ⊘、勾选批量、灰化与合并、reset 全量（边界 + 全灰）、handoff 自动边界、
忙时排队 / 409、入口灰态（`capabilities.agent.features.contextExclusions = false`）。

## 语义（与 #94 数据层一致）

- **灰 = 模型已经不看这条**。两种成因分开：
  - `Excluded`：条目级排除（`contextExcluded`），`restore` 能回来；
  - `Reset`：在 `context.startEntryId` 之前，只能 fork / 往回翻，**不是 restore**。
- **连续、同成因**的灰轮合并成一条带；中间夹非灰轮或换成因就断段。
- **部分排除**不算整轮灰，只标「N 条已排除」。
- 写路径照 `Nous#167` 的契约画（**未上线** —— 今天的部署引擎（0.1.50）没有
  `POST /v1/sessions/:id/context/exclusions`，`wire.md` 与 `dead_paths.rs` 都记着这条等票）：
  一次请求一条审计 entry、批量全成或全不成、工具调用组半选 → 400 + `gaps`、忙时
  **409 不排队**、同 `requestId` 重放原样返回第一次回执（`entryId: 0` = 没变化）。
- 因此入口灰态不是装饰：`capabilities.agent.features.contextExclusions` 声明 `false`
  或没声明时入口一律灰（理由「服务端未声明这个功能」）；**真引擎上今天一律灰**，
  demo 里的 `true` 档是引擎接线后的样子。
- reset 照 Desk wire：忙时 `status: "queued"`，工具轮边界落地（不是 409）。
- demo 不存第二份排除表：灰态全部由内存里的假投影（`contextExcluded` /
  `contextExcludedBy` + `context.startEntryId`）派生。

## 演示控制条

顶部：`contextExclusions true / false`、`空闲 / 运行中`、`⇢ 工具 handoff`、`◫ 重置上下文`、
`⏎ 结束这一轮`（落地排队的 reset）、`↺ 恢复全部排除`、`审计 entry`、`↺ 重置本方案`、`✓ 自检`。

自检：点 `✓ 自检` 或打开 `preview.html?selftest=1`，58 条断言（引擎语义 + 十套 DOM + 真点击流程）
写进控制条下面的黑框；全 PASS 时最后一行是 `全部 58 条 PASS`。

直达：`?scene=s05&open=range`、`?scene=s07&open=palette`、`?scene=s01&open=reset` …
（`open` 可取 palette / panel / drawer / tray / range / stacks / more / reset / handoff / caps-off / busy）。

## 构建

`preview.html` 由四份源拼成（`base.css` 是 A7 2.0 四栏骨架快照，`a6r.css` / `a6r.js` / `sprite.html`
是本票的层）：

```bash
python3 demo/desk-a6r-selective/build.py
```

验证用 headless Chromium 即可（不需要 cargo）：

```bash
chromium --headless=new --no-sandbox --disable-gpu \
  --virtual-time-budget=4000 --dump-dom \
  "file://$PWD/demo/desk-a6r-selective/preview.html?selftest=1"
```

选中的方案写进 `decisions.md` 后再动 Rust（#95）。
