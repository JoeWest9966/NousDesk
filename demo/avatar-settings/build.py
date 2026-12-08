#!/usr/bin/env python3
"""把 preview.template.html + Robohash 的全量图层 → 单文件 preview.html。

数据（图层图片的 base64）内嵌进 HTML —— 交付物是**一个**文件，双击就开，不需要端口。

两条与上游对齐的硬要求（上一版做错过，别再犯）：

1. **颜色是按层独立的**。`set1/<color>/<part>/*.png` 里跨颜色是「同一形状编号、不同染色」
   （`blue_eyes-07.png` ↔ `red_eyes-07.png`），所以成品头像的每一层可以各自一个颜色 ——
   数据按 `layer → color → files` 组织，随机/手选都逐层决定，不是整张一个颜色。
2. **每层全量**。上游 set3 `BaseFace` 90 张、set5 `Cloth` 243、`Top` 365，截断就挑不出设计。

用法：
    git clone --depth 1 --filter=blob:none --sparse https://github.com/e1ven/Robohash.git /tmp/Robohash
    git -C /tmp/Robohash sparse-checkout set robohash/sets
    ROBOHASH=/tmp/Robohash python3 build.py
"""
import base64, io, json, os, pathlib, re, sys
from PIL import Image

HERE = pathlib.Path(__file__).parent
ROOT = pathlib.Path(os.environ.get('ROBOHASH', '/tmp/Robohash')) / 'robohash' / 'sets'
SIZE = 96          # 合成画布 96px（成品图集是 192px，demo 只看观感）
QUALITY = 92       # webp 有损；alpha 保留

META = {
    'set1': ('经典机器人', 'CC-BY-4.0', 'Zikri Kader'),
    'set2': ('怪物', 'CC-BY-3.0', 'Hrvoje Novakovic'),
    'set3': ('机械头', 'CC-BY-3.0', 'Julian Peter Arias'),
    'set4': ('猫', 'CC-BY-4.0', 'David Revoy'),
    'set5': ('人类技师', '免署名（个人/商用）', 'Pablo Stanley'),
}
COLOR_LABEL = {'blue': '蓝', 'brown': '棕', 'green': '绿', 'grey': '灰', 'orange': '橙',
               'pink': '粉', 'purple': '紫', 'red': '红', 'white': '白', 'yellow': '黄'}
PART_CN = [('eyebrow', '眉'), ('eye', '眼'), ('bodycolors', '身体颜色'), ('facecolors', '脸颜色'),
           ('mouth', '嘴'), ('accessor', '配饰'), ('body', '身体'), ('face', '脸'),
           ('wave', '波浪'), ('nose', '鼻'), ('antenna', '天线'), ('baseface', '脸底'),
           ('fur', '毛'), ('cloth', '衣服'), ('facialhair', '胡子'), ('top', '头发'),
           ('head', '头'), ('hair', '头发'), ('shirt', '上衣'), ('colors', '颜色')]


def part_label(dirname):
    tail = dirname.split('#', 1)[1] if '#' in dirname else dirname
    tail = re.sub(r'^\d+', '', tail).lower()
    for key, cn in PART_CN:
        if key in tail:
            return cn
    return tail or '层'


def order_of(dirname):
    return dirname.split('#', 1)[1] if '#' in dirname else dirname


def shape_of(path):
    """形状编号：`001#blue_eyes-07.png` → `7`。跨颜色对齐靠它（上游同一形状换色）。"""
    m = re.search(r'-(\d+)\.png$', path.name)
    return int(m.group(1)) if m else path.name


imgs, seq = {}, 0


def enc(path):
    global seq
    im = Image.open(path).convert('RGBA').resize((SIZE, SIZE), Image.LANCZOS)
    buf = io.BytesIO()
    im.save(buf, format='WEBP', quality=QUALITY, method=6)
    key = f'i{seq}'
    seq += 1
    imgs[key] = 'data:image/webp;base64,' + base64.b64encode(buf.getvalue()).decode()
    return key


def files_of(d):
    files = [f for f in d.iterdir() if f.suffix == '.png' and not f.name.startswith('.')]
    return sorted(files, key=shape_of)


def main():
    if not ROOT.is_dir():
        sys.exit(f'找不到 Robohash 图层：{ROOT}（先按文件头的命令浅克隆，或用 ROBOHASH=… 指定）')
    sets = []
    for sid, (title, lic, author) in META.items():
        entry = {'id': sid, 'title': title, 'license': lic, 'author': author}
        root = ROOT / sid
        parts = sorted([d for d in root.iterdir() if d.is_dir()], key=lambda d: order_of(d.name))
        if sid == 'set1':
            # 颜色是层属性：先把每层的每个颜色都收齐，再按形状对齐（跨颜色形状集合一致）。
            colors = sorted(d for d in root.iterdir() if d.is_dir())
            entry['colored'] = True
            entry['colors'] = [{'id': c.name, 'label': COLOR_LABEL.get(c.name, c.name)} for c in colors]
            entry['layers'] = []
            for c in colors:  # 只为拿到层名与顺序；每层的颜色表下面统一填
                pass
            first = colors[0]
            for part in sorted([d for d in first.iterdir() if d.is_dir()], key=lambda d: order_of(d.name)):
                layer = {'label': part_label(part.name), 'order': order_of(part.name), 'byColor': {}}
                for c in colors:
                    d = root / c.name / part.name
                    layer['byColor'][c.name] = [enc(f) for f in files_of(d)] if d.is_dir() else []
                entry['layers'].append(layer)
        else:
            entry['layers'] = []
            for part in parts:
                files = files_of(part)
                entry['layers'].append({'label': part_label(part.name),
                                        'order': order_of(part.name),
                                        'imgs': [enc(f) for f in files]})
        sets.append(entry)

    data = json.dumps({'sets': sets, 'imgs': imgs}, ensure_ascii=False, separators=(',', ':'))
    tpl = (HERE / 'preview.template.html').read_text()
    (HERE / 'preview.html').write_text(tpl.replace('__DATA__', data, 1))
    print(f'preview.html  {len(imgs)} 张图层（全量），{len(data)/1024/1024:.2f} MB 数据')


if __name__ == '__main__':
    main()
