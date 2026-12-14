#!/usr/bin/env python3
"""Build DriveSync application and MIME type icons from data/icons/source.

The application icon has one master: the production icon omits its "devel"
group and the Devel icon shows it; both profiles share one symbolic master.
Every MIME type icon is assembled from shared tokens (geometry, tones,
palette) plus one pictogram source per category, in a full-color 64 px and a
symbolic 16 px variant. Run without arguments to regenerate the hicolor icons;
run with --check to fail when they are stale or when a source breaks a rule.
"""
import argparse
import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
APP_SOURCE = ROOT / 'data/icons/source'
SOURCE = APP_SOURCE / 'mimetypes'
HICOLOR = ROOT / 'data/icons/hicolor'
TARGET = HICOLOR / 'scalable/mimetypes'
APP_ID = 'com.rtosta.DriveSync'
DEVEL_GROUP = re.compile(r'\n *<!--[^>]*-->\n( *<g id="devel") display="none">(.*?</g>)', re.S)
SVG = 'http://www.w3.org/2000/svg'
ET.register_namespace('', SVG)

# GTK recolors only these elements in symbolic icons.
SYMBOLIC_ELEMENTS = {'g', 'path', 'rect', 'circle'}


def fail(message: str) -> None:
    sys.exit(f'build-icons: {message}')


def mix(color: str, other: str, amount: float) -> str:
    a = [int(color[i:i + 2], 16) for i in (1, 3, 5)]
    b = [int(other[i:i + 2], 16) for i in (1, 3, 5)]
    return '#' + ''.join(f'{round(x + (y - x) * amount):02x}' for x, y in zip(a, b))


def contrast_with_white(color: str) -> float:
    def channel(value: int) -> float:
        c = value / 255
        return c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4
    r, g, b = (channel(int(color[i:i + 2], 16)) for i in (1, 3, 5))
    return 1.05 / (0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05)


def body(path: Path, size: int, symbolic: bool) -> str:
    """Return the drawing of a source file, keeping only SVG elements and attributes."""
    if not path.exists():
        fail(f'missing source {path.relative_to(ROOT)}')
    root = ET.parse(path).getroot()
    if root.get('viewBox') != f'0 0 {size} {size}':
        fail(f'{path.name}: viewBox must be "0 0 {size} {size}"')
    parts = []
    for element in root:
        if not element.tag.startswith(f'{{{SVG}}}') or element.tag.endswith(('}defs', '}title', '}metadata')):
            continue
        for node in element.iter():
            tag = node.tag.split('}')[-1]
            for name in [name for name in node.attrib if name.startswith('{')]:
                del node.attrib[name]
            if symbolic and (tag not in SYMBOLIC_ELEMENTS or {'stroke', 'opacity', 'fill', 'style'} & set(node.attrib)):
                fail(f'{path.name}: symbolic sources use filled path, rect and circle elements without styling')
        parts.append(re.sub(r' xmlns="[^"]+"', '', ET.tostring(element, encoding='unicode')).strip())
    return ''.join(parts)


def page_path(page: dict, height: float) -> str:
    x, y, w, r, f = page['x'], page['y'], page['width'], page['radius'], page['fold']
    return (f'M{x + r} {y}H{x + w - f}L{x + w} {y + f}V{y + height - r}'
            f'a{r} {r} 0 0 1-{r} {r}H{x + r}a{r} {r} 0 0 1-{r}-{r}V{y + r}a{r} {r} 0 0 1 {r}-{r}z')


def fold_path(page: dict) -> str:
    x, y, f, r = page['x'] + page['width'] - page['fold'], page['y'], page['fold'], page['fold_radius']
    return f'M{x} {y}v{f - r}a{r} {r} 0 0 0 {r} {r}h{f - r}z'


def cut_path(size: float, cx: float, cy: float, r: float) -> str:
    return f'M0 0h{size}v{size}H0zM{cx} {cy - r}a{r} {r} 0 1 0 0 {2 * r}a{r} {r} 0 1 0 0-{2 * r}z'


def color_icon(tokens: dict, category: str, badge: str) -> str:
    spec = tokens['color']
    page, tones, b = spec['page'], spec['tones'], spec['badge']
    base = tokens['categories'][category]
    top, bottom = mix(base, '#ffffff', tones['top_white']), mix(base, '#000000', tones['bottom_black'])
    dark = mix(base, '#000000', tones['dark_black'])
    size = spec['size']
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">
  <defs>
    <linearGradient id="body" x1="0" y1="{page['y']}" x2="0" y2="{page['y'] + page['height']}" gradientUnits="userSpaceOnUse">
      <stop stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/>
    </linearGradient>
    <clipPath id="badge-cut"><path clip-rule="evenodd" d="{cut_path(size, b['cx'], b['cy'], b['radius'] + b['gap'])}"/></clipPath>
  </defs>
  <g clip-path="url(#badge-cut)">
    <path fill="{dark}" d="{page_path(page, page['height'])}"/>
    <path fill="url(#body)" d="{page_path(page, page['height'] - page['depth'])}"/>
    <path fill="#ffffff" opacity=".35" d="{fold_path(page)}"/>
    {body(SOURCE / f'{category}.svg', size, False)}
  </g>
  <circle cx="{b['cx']}" cy="{b['cy']}" r="{b['radius']}" fill="#fafafa"/>
  <circle cx="{b['cx']}" cy="{b['cy']}" r="{b['radius'] - 0.5}" fill="none" stroke="#000000" stroke-opacity=".08"/>
  <g color="{dark}">{body(SOURCE / f'badge-{badge}.svg', size, False)}</g>
</svg>
'''


def symbolic_icon(tokens: dict, category: str, badge: str) -> str:
    spec = tokens['symbolic']
    size, b = spec['size'], spec['badge']
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">
  <defs>
    <clipPath id="badge-cut"><path clip-rule="evenodd" d="{cut_path(size, b['cx'], b['cy'], b['cut_radius'])}"/></clipPath>
  </defs>
  <g fill="{spec['fill']}">
    <g clip-path="url(#badge-cut)">{body(SOURCE / f'{category}-symbolic.svg', size, True)}</g>
    {body(SOURCE / f'badge-{badge}-symbolic.svg', size, True)}
  </g>
</svg>
'''


def symbolic_document(spec: dict, drawing: str) -> str:
    size = spec['size']
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">\n'
            f'  <g fill="{spec["fill"]}">{drawing}</g>\n</svg>\n')


def app_icons(tokens: dict) -> dict[Path, str]:
    master = (APP_SOURCE / f'{APP_ID}.svg').read_text()
    if len(DEVEL_GROUP.findall(master)) != 1:
        fail(f'{APP_ID}.svg: expected one commented <g id="devel" display="none"> group')
    symbolic = symbolic_document(tokens['symbolic'], body(APP_SOURCE / f'{APP_ID}-symbolic.svg', 16, True))
    apps, symbolic_apps = HICOLOR / 'scalable/apps', HICOLOR / 'symbolic/apps'
    return {
        apps / f'{APP_ID}.svg': DEVEL_GROUP.sub('', master),
        apps / f'{APP_ID}.Devel.svg': DEVEL_GROUP.sub(r'\n\1>\2', master),
        symbolic_apps / f'{APP_ID}-symbolic.svg': symbolic,
        symbolic_apps / f'{APP_ID}.Devel-symbolic.svg': symbolic,
    }


def build(tokens: dict) -> dict[Path, str]:
    spec = tokens['color']
    for category, base in tokens['categories'].items():
        contrast = contrast_with_white(mix(base, '#ffffff', spec['tones']['top_white']))
        if contrast < spec['min_contrast']:
            fail(f'{category}: white pictogram contrast {contrast:.2f} is below {spec["min_contrast"]}')
    outputs = {}
    for name, icon in tokens['icons'].items():
        if icon['category'] not in tokens['categories']:
            fail(f'{name}: unknown category {icon["category"]}')
        stem = TARGET / f'{tokens["prefix"]}{name}'
        outputs[stem.with_name(stem.name + '.svg')] = color_icon(tokens, icon['category'], icon['badge'])
        outputs[stem.with_name(stem.name + '-symbolic.svg')] = symbolic_icon(tokens, icon['category'], icon['badge'])
    outputs.update(app_icons(tokens))
    # Categories without a pictogram leave blank template lines behind.
    return {path: '\n'.join(line for line in text.splitlines() if line.strip()) + '\n'
            for path, text in outputs.items()}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--check', action='store_true', help='verify generated icons are up to date')
    args = parser.parse_args()
    tokens = json.loads((SOURCE / 'icon-tokens.json').read_text())
    outputs = build(tokens)
    expected = set(outputs)
    present = set(TARGET.glob(f'{tokens["prefix"]}*.svg'))
    if args.check:
        stale = sorted(p.name for p, text in outputs.items() if not p.exists() or p.read_text() != text)
        extra = sorted(p.name for p in present - expected)
        if stale or extra:
            fail(f'icons out of date; run scripts/icons/build-icons.py (stale: {stale}, unexpected: {extra})')
        print(f'{len(outputs)} icons are up to date')
        return
    for path, text in outputs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    for path in present - expected:
        print(f'note: {path.relative_to(ROOT)} is not produced by the template')
    print(f'wrote {len(outputs)} icons')


if __name__ == '__main__':
    main()
