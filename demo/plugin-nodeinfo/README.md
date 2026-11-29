# 库的详情接住引擎 `nodeInfo`（验收证据）

引擎 0.1.43 起（Nous `88c778e`）`GET /v1/modules/graph` 每个节点多一份册页
`nodeInfo`（`layer` / `version` / `crate` / `vendor`，全部照抄各自 `plugin.toml`）。
此前 Desk 对依赖层的库只能显示 `—`：`capacities` 只收录自带端点，库在那里没有条目。

## 两张图

| 文件 | 是什么 |
|---|---|
| `实现-库详情-全屏.png` | 整窗截图（1600×1320 的 Xvfb 屏，窗口 1500 宽 → 宽布局） |
| `实现-库详情-nodeinfo.png` | 详情区放大：`层 platform` / `来源 crate nous-ai` / `客户端登记 库（无入口）` |

`ai` 这个库的 `layer` 与 `crate` 就是从 `nodeInfo` 来的 —— 它在 `capabilities` 里没有条目，
这两格此前一律显示 `—`。

## 怎么验的（可复现）

1. 开发机（`/workspace`）编 `nous-app` 与 `nousdesk` 两份 release 产物（本机不跑编译）。
2. 引擎在本机 **4799** 端口起（不是 4789 —— 那台是另一条线在用的实例，不碰），
   独立 HOME / 独立 `NOUS_DB`，token 由 `--print-token` 生成。
3. Desk 用 `NOUS_DESKTOP_CONFIG` 指到那份临时 `desktop.toml`（host 4799），
   Xvfb `:95` + picom 起窗口，`xdotool` 点「关于 → 插件 → 依赖层 · 库 → durable」。
4. 直接打引擎确认数据源：

   ```sh
   curl -s -H "authorization: Bearer $TOK" http://127.0.0.1:4799/v1/modules/graph \
     | python3 -c 'import json,sys;d=json.load(sys.stdin);
   print(len(d["nodeInfo"]));
   print([i for i in d["nodeInfo"] if i["name"]=="routes"])'
   # → 31
   # → [{'name': 'routes', 'layer': 'platform', 'version': '0.3.0',
   #     'crate': 'nous-routes', 'vendor': 'Nous'}]
   ```

## 还没做的

- **j1900 上跑的还是 0.1.44 的旧产物**（`nodeInfo` 0 条）：那版早于这次提交，
  要真切到真机得先发一次版（0.1.45）。
- 窄窗（<900 单栏）的 M2 竖排**没有截断**：库被依赖 16 个时铺满一屏。
  用户 2026-11-29 在真桌面看过（`routes` 被依赖 16），**判定能忍，不改**。
  原计划「先出 demo 挑截断方式」取消。
