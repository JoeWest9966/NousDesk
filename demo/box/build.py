#!/usr/bin/env python3
"""demo/box/build.py —— 把稿子的字体内嵌成单文件（双击就开）。

    python3 demo/box/build.py            # 全部稿子
    python3 demo/box/build.py preview-v2.html

字体取 `assets/fonts/` 里随产品发布的那几份（Inter / JetBrains Mono）：
demo 用真字体，字宽字重才和桌面端一致；不内嵌的话在别的机器上会静默回退成系统字体，
看起来像"排版变了"，其实是字体没到。产物叫 <名字>.standalone.html，与源稿并排。
"""
import base64
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
FONTS = ROOT / "assets" / "fonts"

FACES = [
    ("Inter", "inter-400.ttf", 400),
    ("Inter", "inter-500.ttf", 500),
    ("Inter", "inter-600.ttf", 600),
    ("Inter", "inter-700.ttf", 700),
    ("JBMono", "jetbrainsmono-400.ttf", 400),
    ("JBMono", "jetbrainsmono-500.ttf", 500),
]


def faces_css() -> str:
    out = []
    for family, name, weight in FACES:
        path = FONTS / name
        if not path.exists():
            raise SystemExit(f"缺字体：{path}")
        encoded = base64.b64encode(path.read_bytes()).decode("ascii")
        out.append(
            f'@font-face{{font-family:"{family}";font-weight:{weight};'
            f'src:url(data:font/ttf;base64,{encoded}) format("truetype");font-display:swap;}}'
        )
    return "\n".join(out)


def build(source: pathlib.Path) -> pathlib.Path:
    text = source.read_text(encoding="utf-8")
    if "<!--FONTS-->" not in text:
        raise SystemExit(f"{source.name} 里没有 <!--FONTS--> 占位符")
    out = text.replace("<!--FONTS-->", faces_css())
    target = source.with_name(f"{source.stem}.standalone.html")
    target.write_text(out, encoding="utf-8")
    print(f"wrote {target} ({target.stat().st_size} bytes)")
    return target


def main() -> None:
    names = sys.argv[1:] or [p.name for p in sorted(HERE.glob("*.html")) if ".standalone." not in p.name]
    for name in names:
        build(HERE / name)


if __name__ == "__main__":
    main()
