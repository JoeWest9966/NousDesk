# demo · 触发器「发布历史 + 一键回滚」

**还没落地**，等用户挑方案。挑完写进 `decisions.md`，再动 `crates/nous-engine` + `crates/nousdesk/src/triggers.rs`。

- 预览：`preview.html`（双击就开，字体已内嵌；`index.html` 是同一份源码，字体走 `fonts/`）
- 面板真宽 464px（和 `trigger_detail` 一致）、真字号（`t().fs()` 那套）、真字体（Inter + JBMono）
- 左侧能切 **3 套方案 × 3 个状态**（列表 / 回滚确认 / 回滚中）；也可以直接带参数开：
  `preview.html?plan=b&st=cfm`（`plan` = a/b/c，`st` = idle/cfm/busy）

## 三套

| | 方案 | 一句话 |
|---|---|---|
| A | 时间线 + 行内二次确认 | 一眼看出「现在是哪一版、往回退几格」；回滚不离开列表。 |
| B | 紧凑表 + 底部操作条 | 一次能看 8 条；选中 → 底部条 → 确认屏，多一步换密度。 |
| C | 差异优先 + 回滚预演 | 先告诉你「这一退动哪些文件、参数少了哪个」，再让你按确认。 |

A/B 纯客户端能做完；C 的「预演」要多一个引擎 dry-run 端点（`POST …/rollback?dryRun=1` 或
`GET …/history/:v/impact`），没这个 C 就只能显示「N 文件」这种粗摘要。

## demo 里省掉的

- 「类别」一节（信息在标题行的 meta 里已有，真机保留，这里为了不把历史推到折叠线以下）。
- 仓库 / 发布检查两节（真机有，和历史同级，A/B 方案里历史放它们**之前**）。
- 深色主题（`NightDrive` / `Cyber` 那几套）没铺 —— 挑定方案后落地时按 `theme.rs` 一次过。

## 生成

```bash
python3 build-preview.py    # index.html → preview.html（字体内嵌）
```