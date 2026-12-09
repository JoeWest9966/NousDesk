#!/usr/bin/env python3
"""demo/box/build.py —— 把 preview.html 的字体内嵌成单文件（双击就开）。

    python3 demo/box/build.py

字体取 `assets/fonts/` 里随产品发布的那几份（Inter / JetBrains Mono）：
demo 用真字体，字宽字重才和桌面端一致；不内嵌的话在别的机器上会静默回退成系统字体，
看起来像"排版变了"，其实是字体没到。
"""
import base64
import pathlib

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


def main() -> None:
    source = (HERE / "preview.html").read_text(encoding="utf-8")
    faces = []
    for family, name, weight in FACES:
        path = FONTS / name
        if not path.exists():
            raise SystemExit(f"缺字体：{path}")
        encoded = base64.b64encode(path.read_bytes()).decode("ascii")
        faces.append(
            f'@font-face{{font-family:"{family}";font-weight:{weight};'
            f'src:url(data:font/ttf;base64,{encoded}) format("truetype");font-display:swap;}}'
        )
    out = source.replace("<!--FONTS-->", "\n".join(faces))
    if "base64" not in out:
        raise SystemExit("preview.html 里没有 <!--FONTS--> 占位符")
    target = HERE / "preview.standalone.html"
    target.write_text(out, encoding="utf-8")
    print(f"wrote {target} ({target.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
