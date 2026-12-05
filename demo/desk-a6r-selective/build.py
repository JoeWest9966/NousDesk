#!/usr/bin/env python3
"""Desk-A6R（#92）demo 的唯一构建入口：把四份源拼成单文件 preview.html。

    python3 demo/desk-a6r-selective/build.py

产物双击即开（无外网、无构建依赖）。base.css 是 A7 2.0 的真实四栏骨架快照；
a6r.css 只在其后追加；a6r.js 是引擎状态机 + 十方案渲染；sprite.html 是内联图标。
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
read = lambda name: (HERE / name).read_text(encoding="utf-8")

html = "".join([
    "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n",
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n",
    "<title>NousDesk · Desk-A6R 挑选式上下文管理 · 十方案（真实四栏 · #81-12 工具卡）</title>\n",
    "<style>\n", read("base.css"), "\n", read("a6r.css"), "\n</style>\n</head>\n<body>\n",
    read("sprite.html"),
    "<div class=\"page\" id=\"app\"></div>\n",
    "<noscript style=\"padding:20px;font:13px system-ui\">这个 demo 全部由脚本渲染：请允许 JavaScript 再打开。</noscript>\n",
    "<script>\n", read("a6r.js"), "\n</script>\n</body>\n</html>\n",
])
(HERE / "preview.html").write_text(html, encoding="utf-8")
print("wrote", HERE / "preview.html", len(html), "chars")
