# 触发器 · 沙箱试跑（dry-run）demo

「改完不用『发布后才知道坏了』」：给触发器喂一段假事件 + 参数取值，引擎跑一遍
工作区版（不是 HEAD），回 stdout/stderr/exit code —— **不落盘、不提交、不触发真事件**。

- `index.html` 开发版（引用 `fonts/`，符号链接到 ../trigger-history/fonts）
- `preview.html` 单文件交付版（字体已内嵌，双击就开；`python3 build-preview.py` 重新生成）
- `?plan=a|b|c` 直开方案；`?st=in|run|ok|err` 直开状态

## 三套

- **A · 面板内嵌节**：试跑节住在详情面板「参数」下面，零跳转。
- **B · 弹层盖住面板**：头部「试跑」按钮点开盖满 464px 的层，输入上输出下，关掉回详情。
- **C · 宽层双栏**：跟「代码 ›」一个交互位，820px 左输入右输出，stdout 再长也不挤。

## 数据源（待引擎实现）

```
POST /v1/trigger-projects/test
body {name, event, params}
→    {ok, exitCode, stdout, stderr, result, elapsedMs}
```
