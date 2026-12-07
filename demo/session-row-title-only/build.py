#!/usr/bin/env python3
"""生成 preview.html：**真机截图**版的「现在 / 改后」对照。

不讲设计、不出方案 —— 两张图都是同一台机器、同一份引擎数据、Xvfb 里跑出来的**真界面**：

- `before`：`main`（`e3ad7db`）打出来的包。
- `after` ：`feat/session-row-title-only` 打出来的包（只改了 `session_row` 里的一段文字）。

两张图唯一的差别就是「会话行第二行的对话内容」不再画；行高 / 角标 / 置顶 / 分支 / 时间 /
hover / 选中 / 右键菜单在哪，两边都在原处。

用法：
  python3 build.py --before /tmp/shot2/before.png --after /tmp/shot2/after.png
"""
import argparse
import base64
import pathlib

OUT = pathlib.Path(__file__).resolve().parent / "preview.html"

# 左列（会话列表）在窗口里的位置：rail 60 → 会话列 280（`Skin::DEFAULT`）。窗口 1280×800。
COL_X, COL_W = 60, 280
COL_Y, COL_H = 120, 400  # 从第一行开始取 400px（约 7 行），2× 放大正好 800 高


def b64(p: pathlib.Path) -> str:
    return base64.b64encode(p.read_bytes()).decode()


def crop_b64(png: pathlib.Path, box, scale: int = 2) -> str:
    from PIL import Image
    im = Image.open(png).convert("RGB").crop(box)
    if scale != 1:
        im = im.resize((im.width * scale, im.height * scale), Image.NEAREST)
    import io

    buf = io.BytesIO()
    im.save(buf, format="PNG", optimize=True)
    return base64.b64encode(buf.getvalue()).decode()


CSS = """
*{box-sizing:border-box}
html,body{margin:0}
body{background:#c9c9c9;color:#1a1a1a;
  font-family:system-ui,"Noto Sans CJK SC","Source Han Sans SC","PingFang SC",sans-serif;
  font-size:13px;-webkit-font-smoothing:antialiased}
header{background:#fff;border-bottom:1px solid #e2e2e2;padding:10px 14px;
  display:flex;flex-wrap:wrap;gap:10px 16px;align-items:center}
header h1{font-size:13px;font-weight:600;margin:0;white-space:nowrap}
header .sw{display:flex;gap:4px;margin-left:auto}
header button{font:inherit;font-size:12px;padding:4px 12px;border:1px solid #e2e2e2;
  background:transparent;color:#333;cursor:pointer}
header button.on{background:#1a1a1a;color:#fff;border-color:#1a1a1a}
.note{padding:8px 14px;background:#fafafa;border-bottom:1px solid #e2e2e2;
  font-size:12px;color:#333;line-height:1.6}
.note b{font-weight:600}
.note code{font-family:ui-monospace,monospace;font-size:11.5px;background:#f0f0f0;padding:0 3px}
.note .ok{color:#0a7a3f}
main{padding:14px;display:flex;flex-direction:column;gap:14px;align-items:flex-start}
.card{background:#fff;border:1px solid #b9b9b9;box-shadow:0 10px 28px rgba(0,0,0,.16)}
.card h2{margin:0;padding:7px 10px;font-size:12px;font-weight:600;border-bottom:1px solid #e2e2e2;
  display:flex;align-items:center;gap:8px}
.card h2 span{font-weight:400;color:#999;font-size:11.5px}
.card img{display:block;max-width:100%}
.full{display:none}
.full.show{display:block}
#fullwrap img{width:1280px;height:800px}
.pair{display:flex;gap:14px;flex-wrap:wrap}
.pair .card img{width:560px;height:800px}
.legend{padding:6px 10px;font-size:11.5px;color:#666;border-top:1px solid #e2e2e2}
"""


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--before", required=True)
    ap.add_argument("--after", required=True)
    args = ap.parse_args()

    before = pathlib.Path(args.before)
    after = pathlib.Path(args.after)
    before_full = b64(before)
    after_full = b64(after)
    before_col = crop_b64(before, (COL_X, COL_Y, COL_X + COL_W, COL_Y + COL_H))
    after_col = crop_b64(after, (COL_X, COL_Y, COL_X + COL_W, COL_Y + COL_H))

    html = f"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>会话行不再显示对话内容 · 真机截图对照</title>
<style>{CSS}</style>
</head>
<body>
<header>
  <h1>会话行：不再显示「对话内容」· 真机截图</h1>
  <div class="sw">
    <button id="b-now" class="on" onclick="show('now')">现在</button>
    <button id="b-after" onclick="show('after')">改后</button>
  </div>
</header>
<div class="note">
  <b>改的是什么：</b>会话行第二行那段对话摘要，不再画（<code>session_row()</code> 里删掉一段
  <code>hl_line(&amp;preview)</code>）。<b>没动的：</b>行高 56 / 名字 13px / 时间 11px /
  📌 置顶 / <code>N 分支</code> / 机器角标 / 未读红点位置 / 「正在输入…」/ hover / 选中 /
  右键菜单全部项。<span class="ok">两个浏览器的滚动位置、列宽、字号完全一致。</span>
  <br><b>空会话那几行</b>（名字空着、从来没有对话内容）第二行原本写的就不是对话，而是
  <code>#id · 模板 · 模型 · cwd</code> —— 那行是「这条会话的标签」，不属于「对话内容」，所以<b>照旧画</b>。
</div>
<main>
  <div class="card full show" id="fullwrap">
    <h2>整窗 · 1280×800 <span id="fullname">现在（main）</span></h2>
    <img id="fullimg" src="data:image/png;base64,{before_full}" alt="">
    <div class="legend">同一台机器、同一份引擎数据（j1900）、同一个 Xvfb 会话，先后跑两个包截的图。</div>
  </div>

  <div class="pair">
    <div class="card">
      <h2>左列 · 现在 <span>2× 放大，前 8 行</span></h2>
      <img src="data:image/png;base64,{before_col}" alt="">
      <div class="legend">第二行：最后一条对话的摘要。</div>
    </div>
    <div class="card">
      <h2>左列 · 改后 <span>2× 放大，同一区域</span></h2>
      <img src="data:image/png;base64,{after_col}" alt="">
      <div class="legend">第二行：只剩未读红点 / 「正在输入…」/ 空会话标签，位置一点没挪。</div>
    </div>
  </div>
</main>
<script>
const IMG = {{
  now: "data:image/png;base64,{before_full}",
  after: "data:image/png;base64,{after_full}",
}};
const NAME = {{ now: "现在（main）", after: "改后（feat/session-row-title-only）" }};
function show(which){{
  document.getElementById('fullimg').src = IMG[which];
  document.getElementById('fullname').textContent = NAME[which];
  document.getElementById('b-now').classList.toggle('on', which === 'now');
  document.getElementById('b-after').classList.toggle('on', which === 'after');
  location.hash = which;
}}
if (location.hash === '#after') show('after');
</script>
</body>
</html>
"""
    OUT.write_text(html, encoding="utf-8")
    print(f"写出 {OUT}  {len(html) / 1024:.0f} KB")


if __name__ == "__main__":
    main()