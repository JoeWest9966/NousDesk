# 设置里的「头像」— demo

`preview.html` 是**唯一的交付物**：单文件、图片与数据内嵌，双击就开（不要端口、不要本地服务器）。

```bash
xdg-open preview.html
```

## 这一页要定什么

1. **设置页多一个 tab「头像」**：左轨给两版顺序 —— 「头像在主题后」（推荐）与「头像在最后」，右上角切换。
2. **两种模式**：
   - **随机组合**：按种子挑套 / （set1 的）颜色 / 每层一张，点「换一张」再来一批。同一个种子 + 同一套
     永远同一张脸 —— 这是将来会话头像「存种子不存图」的前提。
   - **人工挑选**：套、颜色、逐层缩略图手选，实时合成。设计串（`set1/blue 身体:0 脸:2 …`）
     就是将来落到模板 / 触发器字段里的那串东西。
3. **会话行预览**：定义好的一张脸放到列表里是什么观感（28px 圆角 8）。

状态条里那行是**当前引擎分支的能力自证**：两条只读端点（`…/media` 与 `…/media/{name}`）+
挑图公式 v1 的 7 条金矢量自检（JS 里手写的 sha256，`file://` 下也能跑）。

## 数据从哪来

图层来自 Robohash 仓库（`sets/set1…set5`），缩到 96px、每层只取前 6 张 —— demo 只是拿来看观感的。
正式版是 `Nous-Elements` 仓里每套 120 张 192px **成品图**（`media/robohash-*/0000…0119.png`）。

重新生成：`ROBOHASH=/path/to/Robohash python3 build.py`（用法在脚本文件头）。

## 授权

set1 Zikri Kader · CC-BY-4.0；set2 Hrvoje Novakovic · CC-BY-3.0；set3 Julian Peter Arias · CC-BY-3.0；
set4 David Revoy · CC-BY-4.0；set5 Pablo Stanley · 个人/商用免费。正式版把这些写进包的 JSON
（`author` / `license` / `licenseUrl` / `attribution`），界面上要能显示出处。
