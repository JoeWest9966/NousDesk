# 第三方组件与许可证

本仓为 MIT（见 [`LICENSE`](LICENSE)）。它包含/依赖以下第三方资源，各自保留其原始许可证。

## 随包字体（嵌进二进制）

`assets/fonts/*.ttf` 被 `crates/nousdesk/src/fonts.rs` 用 `include_bytes!` 打进可执行文件，
启动时注册进 GPUI。许可原文随仓放在 `assets/fonts/OFL-*.txt`，打包脚本（`scripts/package-linux.sh`）
把它们一并放进 tar.gz 与 `.deb` 的 `usr/share/doc/nousdesk/`。

全部为 [SIL Open Font License 1.1](https://openfontlicense.org)（允许商用、允许再分发、
允许修改后随软件打包；修改版不得使用原作者声明的 Reserved Font Name —— 本仓这批上游**都没有**声明 RFN）。

| 字体 | 上游 | 版权 |
|---|---|---|
| Inter（300/400/500/600/700） | [rsms/inter](https://github.com/rsms/inter) | © 2016 The Inter Project Authors |
| Manrope（400/500/600/700） | [googlefonts/manrope](https://github.com/googlefonts/manrope) | © 2019 The Manrope Project Authors |
| Archivo（400/500/600/700） | [Omnibus-Type/Archivo](https://github.com/Omnibus-Type/Archivo) | © 2020 The Archivo Project Authors |
| JetBrains Mono（400/500） | [JetBrains/JetBrainsMono](https://github.com/JetBrains/JetBrainsMono) | © 2020 The JetBrains Mono Project Authors |

**改动说明**（OFL 要求可追溯）：取 Google Fonts 的可变字体，用 fontTools
在每一档字重上实例化并做**拉丁子集化**，再统一内部族名/PostScript 名（Inter / Manrope /
Archivo / JetBrainsMono）。字形轮廓未改，文件内版权行与许可链接保留。

`OFL-*.txt` 取的是**同一个 Google Fonts 发布**里的原件（与二进制同源），
所以版权年份可能与字体 name 表里的上游年份差一年（上游自己就不一致）。

> 曾经的 IBM Plex Sans 已移除：上游声明了 `Reserved Font Name "Plex"`，子集化后沿用原名不合规，
> 且无任何皮肤引用它。

## 依赖（crates.io）

| 组件 | 许可证 |
|---|---|
| [gpui-kit](https://github.com/longbridge/gpui-kit)（gpui-kit / gpui-component / gpui-base / gpui-kit-assets） | Apache-2.0 |
| [gpui-pre](https://github.com/zed-industries/zed)（Zed 的 GPUI 及其子 crate） | Apache-2.0 |
| Lucide 图标（gpui-kit-assets 内嵌） | ISC |
| syntect / image / zbus / tokio / serde / reqwest 等 | MIT OR Apache-2.0（双授权）为主 |

完整依赖树与版本见 `Cargo.lock`。存在若干 MPL-2.0（文件级 copyleft、不传染本仓代码）
与 BSD / ISC / Zlib 许可的传递依赖，均为宽松条款，与 MIT 分发方式兼容。

> 注：`cbindgen` / `dwrote` 仅出现在 Windows / 构建期路径上，不进入 Linux 产物。