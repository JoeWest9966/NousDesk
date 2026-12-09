# 设置里的「头像」— demo

`preview.html` 是**唯一的交付物**：单文件、图片与数据内嵌（1513 张图层，webp），双击就开
（不要端口、不要本地服务器）。

```bash
xdg-open preview.html
```

## 这一页要定什么

1. **设置页多一个 tab「头像」**：左轨两版顺序 —— 「头像在主题后」（推荐）/「头像在最后」，
   右上角切换。
2. **两种模式**（它们的行为故意不一样）：
   - **随机组合 = 对齐上游 `robohash.org`**：`set1` 整张同一个配色（上游就是一个颜色目录），
     每层随机一个形状；点「换一张」换一批。同一个种子 + 同一套永远同一张脸。
   - **人工挑选 = 设计场景**：**每一层各自一个颜色**（10 个色点是逐层的），再逐层挑形状。
     设计串形如 `set1 身体:pink#2 脸:pink#5 配饰:white#0 眼:pink#8 嘴:pink#7`。
3. **会话行预览**：同一张脸放进列表（28px 圆角 8）的观感。

状态条里是**当前引擎分支的能力自证**：两条只读端点 + 挑图公式 v1 的 7 条金矢量自检
（JS 手写 sha256，`file://` 下也能跑）。

## 上游的两条硬事实（第一版 demo 都做错了）

1. **颜色是层属性，不是整张图属性**：`set1/<color>/<part>/*.png` 跨颜色是「同一形状编号、
   不同染色」—— `blue_eyes-07.png` ↔ `red_eyes-07.png`。所以「部件不同颜色」在素材层面是成立的。
   （上游 `assemble()` 用一个 color 目录 = 整张同色，我们只在随机模式照做。）
2. **每层全量**：上游 `set3/005#01BaseFace` 90 张、`set5/004#Cloth` 243、`set5/006#Top` 365。
   第一版每层只嵌了前 6 张，挑不出设计 —— 现在 5 套共 1513 张全部内嵌，层顺序按目录名
   `#` 后的序号（与上游 `roboparts.sort(key=lambda x: x.split("#")[1])` 一致）。

## 数据从哪来

图层来自 Robohash 仓库（`sets/set1…set5`），96px、webp q92、全量。重新生成：

```bash
git clone --depth 1 --filter=blob:none --sparse https://github.com/e1ven/Robohash.git /tmp/Robohash
git -C /tmp/Robohash sparse-checkout set robohash/sets
ROBOHASH=/tmp/Robohash python3 build.py
```

正式版里这套素材是 `Nous-Elements` 仓的 `media/<包 id>/`，每套另存 120 张 192px 成品图
（`0000.png…0119.png`）供「单张 pick」用 —— 见下面这条待拍板的取舍。

## 待拍板：成品图集 vs 图层组合

现在的引擎方案是「包里存 120 张成品图，`pick = sha256(seed) % 120`」——单张挑图，
120 个会话之后必然撞脸。上游的组合空间是**每层候选数的乘积**（set1 是 10⁵ 量级）。

如果要「与上游对齐」，就得改成：元素仓存**图层**（`media/<包>/<part>/<color>/<shape>.png`
+ 包 JSON 里声明层顺序与配色），`pick` 变成逐层 hash，成品图在客户端合成并缓存。
这个 demo 演示的正是这条路的观感。

## 授权

set1 Zikri Kader · CC-BY-4.0；set2 Hrvoje Novakovic · CC-BY-3.0；set3 Julian Peter Arias · CC-BY-3.0；
set4 David Revoy · CC-BY-4.0；set5 Pablo Stanley · 个人/商用免费。
