# 触发器 · 触发流水（fires）demo

排障账本：每个触发器什么时间、被谁、什么参数、跑成什么结果。
引擎已有半本账（fires 表 + `GET /v1/triggers/{code}/fires`），缺 `fired_by` / `params`
两列 + `since` 游标 —— demo 先钉外观。

- `index.html` 开发版（fonts/ 内嵌 woff2 同套）
- `preview.html` 单文件交付版（`python3 build-preview.py` 重新生成）
- `?plan=a|b|c|d` 直开方案；`?st=ok|bad|empty` 直开账本状态

## 四套

- **A · 紧凑表**：状态点 / 谁 / 事件摘要 / 时间四列，点行展开参数 + note。跟发布历史（B 方案）视觉同构。
- **B · 聊天流水**：头像 + 谁 + 时间 + 正文 + 结果行，像看会话记录。
- **C · 统计头 + 表**：FireCounts 四格（成/跳过/坏/跑着）+ A 的表。
- **D · 宽层双栏**：820px 层（同代码/试跑交互位），左筛选列表右点选详情，参数整段平铺。

每套都画上「发布历史」节当参照物——看两节在 464px 面板里会不会打架。
