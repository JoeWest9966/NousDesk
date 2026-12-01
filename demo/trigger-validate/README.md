# 触发器 · 清单校验（validate）demo

编辑 `nous.json` 时就地标红：字段缺失、`name` ≠ 目录名、`params[i].type` 不在六词表、
可选参数类型和默认值打架、把参数写成顶层键。**毫秒级，不编译**。

- `index.html` 开发版 / `preview.html` 单文件（`python3 build-preview.py`）
- `?plan=a|b|c`、`?st=validate|err|ok`

## 三套

- **A · 顶部横幅 + 可展开清单**：一条红条 + 点开列全，平时只占 30px。
- **B · 底部问题面板（IDE 式）**：底部常驻逐条列 + 行号红标，点条跳行。
- **C · 行内气泡 + 头部计数**：坏行淡红底 + 行尾红气泡，零额外占高。

## 范围（票面要写死）

只做**清单层**（复用 `nous_repo::validate_manifest`，跟发布同一份判据）；
**编译诊断不做**（`cargo check` 10–90s，且 #108 沙箱试跑已经覆盖执行层）。
阶梯：validate（毫秒·清单）→ test（秒级·跑起来）→ publish（分钟级·提交）。

```
POST /v1/trigger-projects/validate
body {name, manifest}            // 草稿，不读盘
→    {ok, issues: [{field, problem, line}]}
```
