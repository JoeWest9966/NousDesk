#!/usr/bin/env python3
"""把 preview.template.html + Robohash 图层 → 单文件 preview.html。

数据（图层 PNG 的 base64）内嵌进 HTML —— 交付物是**一个**文件，双击就开，不需要端口。

用法：

    # 一份 Robohash 的浅克隆（只为了拿 sets/ 里的图层，不进我们任何仓）
    git clone --depth 1 --filter=blob:none --sparse https://github.com/e1ven/Robohash.git /tmp/Robohash
    git -C /tmp/Robohash sparse-checkout set robohash/sets

    ROBOHASH=/tmp/Robohash python3 build.py

图层会缩到 96px、每层取前 6 张（demo 只要够挑出观感；正式版用完整图层与 192px 成品图）。
"""
import base64, io, json, os, pathlib, re, sys
from PIL import Image

HERE = pathlib.Path(__file__).parent
ROOT = pathlib.Path(os.environ.get('ROBOHASH', '/tmp/Robohash')) / 'robohash' / 'sets'
SIZE, PER_LAYER = 96, 6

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


def png_dirs(root):
    out = []
    for dirpath, _, filenames in os.walk(root):
        if any(f.endswith('.png') for f in filenames):
            out.append(pathlib.Path(dirpath))
    return out


imgs, seq = {}, 0


def enc(path):
    global seq
    im = Image.open(path).convert('RGBA').resize((SIZE, SIZE), Image.LANCZOS)
    buf = io.BytesIO()
    im.save(buf, format='PNG', optimize=True)
    key = f'i{seq}'
    seq += 1
    imgs[key] = 'data:image/png;base64,' + base64.b64encode(buf.getvalue()).decode()
    return key


def layers_of(root):
    dirs = sorted(png_dirs(root), key=lambda p: (order_of(p.name), str(p)))
    out = []
    for d in dirs:
        files = sorted(f for f in d.iterdir() if f.suffix == '.png' and not f.name.startswith('.'))
        if files:
            out.append({'label': part_label(d.name), 'dir': str(d.relative_to(root)),
                        'imgs': [enc(f) for f in files[:PER_LAYER]]})
    return out


def main():
    if not ROOT.is_dir():
        sys.exit(f'找不到 Robohash 图层：{ROOT}（先按文件头的命令浅克隆一份，或用 ROBOHASH=… 指定）')
    sets = []
    for sid, (title, lic, author) in META.items():
        entry = {'id': sid, 'title': title, 'license': lic, 'author': author}
        if sid == 'set1':
            entry['colors'] = [{'id': c.name, 'label': COLOR_LABEL.get(c.name, c.name),
                                'layers': layers_of(c)}
                               for c in sorted(d for d in (ROOT / sid).iterdir() if d.is_dir())]
        else:
            entry['layers'] = layers_of(ROOT / sid)
        sets.append(entry)

    data = json.dumps({'sets': sets, 'imgs': imgs}, ensure_ascii=False, separators=(',', ':'))
    tpl = (HERE / 'preview.template.html').read_text()
    (HERE / 'preview.html').write_text(tpl.replace('__DATA__', data, 1))
    print(f'preview.html  {len(imgs)} 张图层，{len(data)/1024/1024:.2f} MB 数据')


if __name__ == '__main__':
    main()
