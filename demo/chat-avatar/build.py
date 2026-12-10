#!/usr/bin/env python3
"""把 preview.template.html + 元素库的图层 → 单文件 preview.html。

数据（图层 webp 的 base64、字体子集）内嵌进 HTML —— 交付物是**一个**文件，
双击就开，不需要端口、不需要服务器。

素材来自元素库（`media/<包>/<层>/[<配色>/]<0000>.png`，512px），这里缩到 96px
（最大显示 44 CSS px × DPR 2 = 88，再留一档余量）存 webp。挑图公式与金矢量
跟 `crates/nous-engine/src/media.rs` 一字不差（JS 里手写 sha256）。

用法：
    NOUS_ELEMENTS=/opt/Nous-Elements python3 build.py
"""
import base64, io, json, os, pathlib, re, sys
from PIL import Image

HERE = pathlib.Path(__file__).parent
ROOT = pathlib.Path(os.environ.get('NOUS_ELEMENTS', '/opt/Nous-Elements'))
SIZE = 96          # 图层画布 96px（最大显示 44 @2x = 88，不放大）
QUALITY = 92       # webp 有损；alpha 保留
FONT = '/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc'
FONT_INDEX = 2     # ttc 里的 Noto Sans CJK SC
MONO = '/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf'

# 6 套在元素库里的包 id（清单端点按这个顺序给）
PACKAGES = ['robohash-robots', 'robohash-monsters', 'robohash-heads',
            'robohash-cats', 'robohash-humans', 'robohash-apes']

# demo 里要写的中文 + 数字 + 拉丁字母：字体只留这些字，体积从 19MB 降到几十 KB
TEXT_SAMPLE = (
    '对话页头像方案 会话列表 消息气泡 助手 用户 工具卡 只读 同一套图像集 '
    '种子 尺寸 档位 显示 取源 缓存 图层 叠图 配色 整张同色 逐层 上游 观感 '
    '金矢量 自检 通过 条 版本 元素库 端点 清单 形状 数 套 机器人 怪物 机械头 猫 人类技师 星际猿 '
    '经典 对比 现在 方案 一 二 三 四 五 六 七 八 九 十 圆角 方形 选中 未读 分支 置顶 正在输入 '
    '昨天 前 月 日 重构 收尾 实测 行高 间距 留白 浅色 强调色 正文 标题 元信息 时间 右侧 左列 '
    '第一 第二 第三 第四 第五 第六 第七 第八 第九 最高 最宽 宽度 高度 像素 缩放 失真 清晰 '
    '你 我 他 它 的 了 在 是 有 不 会 就 都 也 和 与 或 把 被 让 给 从 到 对 这 那 哪 谁 什 么 '
    '吗 呢 吧 啊 好 很 更 最 再 又 还 只 刚 已 未 没 能 要 得 过 去 来 出 进 上 下 里 外 前 后 '
    '请 问 先 看 一 眼 再 说 说 明 顺 序 每 个 各 自 同一 张 脸 换 色 不 换 脸 '
    'abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789 '
    '/v1/elements/packages/{id}/media …/media/{layer}/{name} '
    'sha256 H_avatar H_layer pick v2 DPR 2× 28px 40px 56px 80px 96px 128px 220px '
    '· — « » 「 」 ： ， 。 、 （ ） ！ ？ + - = % × / | # @ _'
)


def enc(im):
    buf = io.BytesIO()
    im.save(buf, format='WEBP', quality=QUALITY, method=6)
    return 'data:image/webp;base64,' + base64.b64encode(buf.getvalue()).decode()


def shape_no(path):
    """形状编号：`0007.png` → 7（跨颜色对齐靠它）。"""
    m = re.search(r'(\d+)\.png$', path.name)
    return int(m.group(1)) if m else path.name


def union_box(d):
    """一层里所有形状在 96px 下的 alpha 并集 bbox（紧裁用；全透明的层回 None）。"""
    u = None
    for f in d.glob('*.png'):
        im = Image.open(f).convert('RGBA').resize((SIZE, SIZE), Image.LANCZOS)
        bb = im.getbbox()
        if bb is None:
            continue
        u = bb if u is None else (min(u[0], bb[0]), min(u[1], bb[1]), max(u[2], bb[2]), max(u[3], bb[3]))
    return list(u) if u else None


def main():
    if not (ROOT / 'media').is_dir():
        sys.exit(f'找不到元素库图层：{ROOT}/media（用 NOUS_ELEMENTS=… 指定）')
    imgs, seq = {}, 0

    def enc1(path):
        nonlocal seq
        im = Image.open(path).convert('RGBA').resize((SIZE, SIZE), Image.LANCZOS)
        key = f'i{seq}'
        seq += 1
        imgs[key] = enc(im)
        return key

    sets = []
    for pid in PACKAGES:
        meta = json.load(open(ROOT / 'packages' / f'{pid}.json'))
        media = meta.get('media') or {}
        colors = list(media.get('colors') or [])
        entry = {'id': pid, 'title': meta.get('name', pid), 'author': meta.get('author', ''),
                 'license': meta.get('license', ''), 'colors': colors, 'layers': [], 'boxes': {}}
        for layer in media.get('layers') or []:
            d = ROOT / 'media' / pid / layer
            if colors:
                by = {}
                for c in colors:
                    files = sorted(f for f in (d / c).glob('*.png') if not f.name.startswith('.'))
                    by[c] = [enc1(f) for f in sorted(files, key=shape_no)]
                entry['boxes'][layer] = union_box(d / colors[0])
                entry['layers'].append({'name': layer, 'byColor': by})
            else:
                files = sorted(f for f in d.glob('*.png') if not f.name.startswith('.'))
                entry['boxes'][layer] = union_box(d)
                # `background` 是整张不透明的底：透明人物默认不画它（否则那套直接变成方块）。
                entry['layers'].append({'name': layer, 'skip': 'background' in layer.lower(),
                                        'imgs': [enc1(f) for f in sorted(files, key=shape_no)]})
        sets.append(entry)

    fonts = font_faces()
    data = json.dumps({'sets': sets, 'imgs': imgs}, ensure_ascii=False, separators=(',', ':'))
    icons = json.load(open(HERE / 'icons.json'))
    tpl = (HERE / 'preview.template.html').read_text()
    html = (tpl
            .replace('__DATA__', data, 1)
            .replace('__ICONS__', json.dumps(icons, ensure_ascii=False, separators=(',', ':')), 1)
            .replace('__FONT_SANS__', fonts['sans'], 1)
            .replace('__FONT_MONO__', fonts['mono'], 1))
    (HERE / 'preview.html').write_text(html)
    total = sum(len(s['layers']) for s in sets)
    print(f'preview.html  {len(imgs)} 张图层 / {total} 层 / {len(sets)} 套，'
          f'{len(data)/1024/1024:.2f} MB 数据')


def font_faces():
    """中文 + 等宽两个字体的子集（只留 demo 里出现的字），woff2 base64。"""
    from fontTools import subset
    from fontTools.ttLib import TTCollection, TTFont

    def woff2(font):
        opts = subset.Options()
        opts.flavor = 'woff2'
        opts.layout_features = ['*']
        opts.notdef_outline = True
        sub = subset.Subsetter(opts)
        sub.populate(text=TEXT_SAMPLE)
        sub.subset(font)
        buf = io.BytesIO()
        font.flavor = 'woff2'
        font.save(buf)
        return 'data:font/woff2;base64,' + base64.b64encode(buf.getvalue()).decode()

    sans = TTCollection(FONT).fonts[FONT_INDEX]
    mono = TTFont(MONO)
    return {'sans': woff2(sans), 'mono': woff2(mono)}


if __name__ == '__main__':
    main()
