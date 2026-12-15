#!/usr/bin/env python3
"""Generates GNOME / libadwaita-style SVG mockups for the duplicate finder app."""
import os
from html import escape as esc

OUT = os.path.dirname(os.path.abspath(__file__))
if "--dark" in __import__("sys").argv:
    OUT = os.path.join(OUT, "dark")
os.makedirs(OUT, exist_ok=True)

FONT = "'Adwaita Sans', Inter, Cantarell, sans-serif"
MONO = "'Adwaita Mono', 'JetBrains Mono', 'DejaVu Sans Mono', monospace"

import sys

# Accent follows the user's system setting in the real app. Mockups default to the
# libadwaita default (blue); run with --accent=purple to preview another accent.
DARK = '--dark' in sys.argv

ACCENTS = {   # (accent_bg_color, accent_color light, 15% tint light, accent_color dark, 15% tint dark)
    'blue': ('#3584e4', '#0461be', '#e0ecfb', '#78aeed', '#344052'),
    'purple': ('#9141ac', '#8939a4', '#efe3f4', '#d19ae0', '#463a4b'),
    'teal': ('#2190a4', '#007184', '#dcf0f3', '#7fd4e2', '#2f4549'),
}
_acc = next((a.split('=')[1] for a in sys.argv if a.startswith('--accent=')), 'blue')
_a = ACCENTS[_acc]

LIGHT_C = {
    # libadwaita light-style colours (named colours: window, view, headerbar, sidebar, card)
    'window': '#fafafb', 'header': '#ffffff', 'sidebar': '#ebebed', 'card': '#ffffff',
    'line': '#e6e6e9', 'sep': '#ececef', 'fg': '#2e2e32', 'dim': '#6f6f75', 'faint': '#a3a3a9',
    'btn': '#e6e6ea', 'entry': '#e1e1e5', 'select': '#d9d9de',
    'accent': _a[0], 'accent_fg': _a[1], 'accent_tint': _a[2],
    # semantic colours: use ONLY for their meaning (.success, .warning, .destructive-action)
    'success_bg': '#2ec27e', 'success': '#1b8553', 'success_tint': '#e0f6ec',
    'warning': '#9c6e03', 'warning_tint': '#fbf2da',
    'red': '#e01b24', 'destructive': '#c30000', 'red_tint': '#fde3e3',
    'toast': '#353538',
    # surfaces and small parts
    'dialog': '#ffffff', 'dialog_bg': '#fafafb', 'raised': '#ffffff', 'inset': '#f3f3f5',
    'track': '#d4d4d9', 'track2': '#e2e2e7', 'skeleton': '#dcdce1', 'skeleton2': '#e2e2e6',
    'check_bg': '#ffffff', 'check_border': '#b4b4ba', 'tick': '#b0b0b6', 'todo': '#c4c4ca',
    'todo_seg': '#d0d0d5', 'switch_off': '#cfcfd4', 'divider': '#d5d5da', 'backdrop': '#dedee3',
    'win_stroke': '#000000', 'win_stroke_op': '0.1', 'shadow_op': '0.09',
    # GNOME palette colours, for illustrations / file-type thumbnails only
    'il_blue': '#1c71d8', 'il_blue_tint': '#dbe8f9', 'il_yellow': '#f5c211',
    'il_yellow_tint': '#fbf0c9', 'il_brown': '#865e3c', 'il_red': '#e01b24',
    'ill_back': '#dcdce1', 'ill_doc': '#ffffff', 'ill_stroke': '#b9b9c0', 'ill_line': '#d4d4da',
    'iso_disc': '#b4b4bb',
}

DARK_C = dict(LIGHT_C, **{
    # libadwaita dark-style colours
    'window': '#222226', 'header': '#2e2e32', 'sidebar': '#2e2e32', 'card': '#343438',
    'line': '#151517', 'sep': '#404044', 'fg': '#ffffff', 'dim': '#a2a2a7', 'faint': '#707075',
    'btn': '#3d3d41', 'entry': '#3a3a3e', 'select': '#46464a',
    'accent_fg': _a[3], 'accent_tint': _a[4],
    'success_bg': '#26a269', 'success': '#8ff0a4', 'success_tint': '#32443f',
    'warning': '#f8e45c', 'warning_tint': '#4d4734',
    'red': '#c01c28', 'destructive': '#ff7b63', 'red_tint': '#4a2f31',
    'toast': '#4a4a4e',
    'dialog': '#36363a', 'dialog_bg': '#2a2a2e', 'raised': '#5a5a5f', 'inset': '#2e2e32',
    'track': '#4a4a4e', 'track2': '#3e3e42', 'skeleton': '#3e3e42', 'skeleton2': '#38383c',
    'check_bg': '#2e2e32', 'check_border': '#707076', 'tick': '#5c5c60', 'todo': '#5c5c60',
    'todo_seg': '#4a4a4e', 'switch_off': '#545458', 'divider': '#151517', 'backdrop': '#141416',
    'win_stroke': '#000000', 'win_stroke_op': '0.6', 'shadow_op': '0.35',
    'il_blue_tint': '#2a3a55', 'il_yellow_tint': '#4a4230', 'il_brown': '#e0b060', 'il_red': '#ff7b63',
    'ill_back': '#3e3e42', 'ill_doc': '#2e2e32', 'ill_stroke': '#707076', 'ill_line': '#4a4a4e',
    'iso_disc': '#6c6c72',
})

C = DARK_C if DARK else LIGHT_C
W, H = 1200, 900
PAD = 24
SW = 360  # sidebar width


# ---------- primitives ----------
def tw(s, size, weight=400):
    return len(s) * size * (0.585 if weight >= 600 else 0.55)


def T(x, y, s, size=15, weight=400, fill=None, anchor='start', family=FONT, opacity=None):
    a = f' text-anchor="{anchor}"' if anchor != 'start' else ''
    o = f' opacity="{opacity}"' if opacity is not None else ''
    return (f'<text x="{x:g}" y="{y:g}" font-family="{family}" font-size="{size}" '
            f'font-weight="{weight}" fill="{fill or C["fg"]}"{a}{o}>{esc(s)}</text>')


def R(x, y, w, h, r=0, fill='none', stroke=None, sw=1, opacity=None, extra=''):
    s = f' stroke="{stroke}" stroke-width="{sw}"' if stroke else ''
    o = f' opacity="{opacity}"' if opacity is not None else ''
    rr = f' rx="{r}"' if r else ''
    return f'<rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}"{rr} fill="{fill}"{s}{o}{extra}/>'


def L(x1, y1, x2, y2, color, sw=1):
    return f'<line x1="{x1:g}" y1="{y1:g}" x2="{x2:g}" y2="{y2:g}" stroke="{color}" stroke-width="{sw}"/>'


def G(ident, *parts, extra=''):
    return f'<g id="{ident}"{extra}>' + ''.join(parts) + '</g>'


def card(x, y, w, h, r=12, stroke=None, sw=1):
    st = f' stroke="{stroke}" stroke-width="{sw}"' if stroke else ' stroke="#000006" stroke-opacity="0.06"'
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{C["card"]}"{st} filter="url(#card-shadow)"/>'


def sep(x1, x2, y):
    return L(x1, y + 0.5, x2, y + 0.5, C['sep'])


ICONS = {
    'close': '<path d="M4 4L12 12M12 4L4 12"/>',
    'menu': '<path d="M2.5 4H13.5M2.5 8H13.5M2.5 12H13.5"/>',
    'plus': '<path d="M8 2.5V13.5M2.5 8H13.5"/>',
    'back': '<path d="M10 3L5 8L10 13"/>',
    'chev_right': '<path d="M6 3L11 8L6 13"/>',
    'chev_down': '<path d="M3.5 6L8 10.5L12.5 6"/>',
    'search': '<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/>',
    'folder': '<path d="M1.5 4.5C1.5 3.4 2.4 2.5 3.5 2.5H6.2L7.8 4H12.5C13.6 4 14.5 4.9 14.5 6V11.5C14.5 12.6 13.6 13.5 12.5 13.5H3.5C2.4 13.5 1.5 12.6 1.5 11.5Z"/>',
    'lock': '<rect x="3" y="7" width="10" height="7" rx="1.5"/><path d="M5.2 7V5.2C5.2 3.4 6.4 2.2 8 2.2C9.6 2.2 10.8 3.4 10.8 5.2V7"/>',
    'unlock': '<rect x="3" y="7" width="10" height="7" rx="1.5"/><path d="M5.2 7V5.2C5.2 3.4 6.4 2.2 8 2.2C9.3 2.2 10.3 3 10.7 4.2"/>',
    'trash': '<path d="M2.5 4.2H13.5M6 4.2V2.5H10V4.2M3.8 4.2L4.6 13.8H11.4L12.2 4.2M6.6 6.8V11.2M9.4 6.8V11.2"/>',
    'check': '<path d="M3 8.5L6.5 12L13 4.5"/>',
    'doc': '<path d="M3.5 1.5H9.5L12.5 4.5V14.5H3.5Z"/><path d="M9.5 1.5V4.5H12.5"/>',
    'image': '<rect x="1.5" y="2.5" width="13" height="11" rx="1.5"/><circle cx="5.5" cy="6" r="1.2"/><path d="M2 12L6 8.5L9 11L11 9L14 12"/>',
    'history': '<circle cx="8" cy="8" r="6"/><path d="M8 4.8V8L10.3 9.5"/>',
    'info': '<circle cx="8" cy="8" r="6.3"/><path d="M8 7.3V11.3"/><circle cx="8" cy="4.9" r="0.9" fill="currentColor" stroke="none"/>',
    'bell': '<path d="M4 11V7.2C4 4.8 5.8 3 8 3C10.2 3 12 4.8 12 7.2V11L13.2 12.2H2.8Z"/><path d="M6.6 14C7.2 14.7 8.8 14.7 9.4 14"/>',
    'external': '<path d="M9 2.5H13.5V7M13.5 2.5L7.5 8.5M11.5 9.5V13.5H2.5V4.5H6.5"/>',
    'swap': '<path d="M2.5 5.5H13.5L11 3M13.5 10.5H2.5L5 13"/>',
    'wand': '<path d="M2.5 13.5L9.5 6.5M8.5 5.5L10.5 7.5M12 1.8V4.2M10.8 3H13.2M13.8 7V8.6M13 7.8H14.6M6.8 1.8V3M6.2 2.4H7.4"/>',
    'sort': '<path d="M4.5 2.5V13.5M2 11L4.5 13.5L7 11M9.5 4H14M9.5 8H12.8M9.5 12H11.5"/>',
    'eye': '<path d="M1.5 8C3 5 5.3 3.5 8 3.5C10.7 3.5 13 5 14.5 8C13 11 10.7 12.5 8 12.5C5.3 12.5 3 11 1.5 8Z"/><circle cx="8" cy="8" r="2.2"/>',
    'link': '<path d="M6.5 9.5L9.5 6.5"/><path d="M7 4.5L8.3 3.2C9.7 1.8 11.9 1.8 13 3C14.2 4.1 14.2 6.3 12.8 7.7L11.5 9"/><path d="M9 11.5L7.7 12.8C6.3 14.2 4.1 14.2 3 13C1.8 11.9 1.8 9.7 3.2 8.3L4.5 7"/>',
    'move': '<path d="M1.5 4.5C1.5 3.4 2.4 2.5 3.5 2.5H6.2L7.8 4H12.5C13.6 4 14.5 4.9 14.5 6V11.5C14.5 12.6 13.6 13.5 12.5 13.5H3.5C2.4 13.5 1.5 12.6 1.5 11.5Z"/><path d="M5.5 9H10.5M8.8 7.2L10.6 9L8.8 10.8"/>',
    'zoom': '<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14M7 5V9M5 7H9"/>',
    'pause': '<path d="M5.5 3.5V12.5M10.5 3.5V12.5"/>',
    'stop': '<rect x="3.5" y="3.5" width="9" height="9" rx="1.5"/>',
    'chev_up': '<path d="M3.5 10L8 5.5L12.5 10"/>',
    'arrow_up': '<path d="M8 13V3M4 7L8 3L12 7"/>',
    'warning': '<path d="M8 2.2L14.2 13.3H1.8Z"/><path d="M8 6.5V9.3"/><circle cx="8" cy="11.3" r="0.8" fill="currentColor" stroke="none"/>',
    'copy': '<rect x="5" y="5" width="9" height="9" rx="1.5"/><path d="M11 5V3.5C11 2.7 10.3 2 9.5 2H3.5C2.7 2 2 2.7 2 3.5V9.5C2 10.3 2.7 11 3.5 11H5"/>',
    'chip': '<rect x="4" y="4" width="8" height="8" rx="1.5"/><path d="M6 2V4M10 2V4M6 12V14M10 12V14M2 6H4M2 10H4M12 6H14M12 10H14"/>',
    'star': '<path d="M8 1.8L9.8 5.7L14 6.1L10.8 8.9L11.8 13.1L8 10.9L4.2 13.1L5.2 8.9L2 6.1L6.2 5.7Z" fill="currentColor" stroke="none"/>',
}


def icon(name, x, y, size=16, color=None, sw=1.5):
    color = color or C['fg']
    s = size / 16
    return (f'<g transform="translate({x:g},{y:g}) scale({s:.4f})" color="{color}" fill="none" '
            f'stroke="{color}" stroke-width="{sw}" stroke-linecap="round" stroke-linejoin="round">'
            f'{ICONS[name]}</g>')


def checkbox(x, y, checked, size=20):
    if checked:
        return R(x, y, size, size, 5, fill=C['accent']) + icon('check', x + 3, y + 3, size - 6, '#ffffff', 2.4)
    return R(x + 1, y + 1, size - 2, size - 2, 5, fill=C['check_bg'], stroke=C['check_border'], sw=2)


def check_on_photo(x, y, checked, size=22):
    """Checkbox over a photo. A dark chip keeps the box visible on light and dark images."""
    pad = 4
    return (R(x - pad, y - pad, size + pad * 2, size + pad * 2, 8, fill='#000000', opacity=0.45)
            + checkbox(x, y, checked, size))


def pill(x, y, w, h, label, style='neutral', ic=None, size=14.5, r=None):
    fills = {'neutral': (C['btn'], C['fg']), 'suggested': (C['accent'], '#ffffff'),
             'destructive': (C['red'], '#ffffff'), 'flat': ('none', C['fg'])}
    bg, fg = fills[style]
    r = h / 2 if r is None else r
    content_w = tw(label, size, 600) + (24 if ic else 0)
    cx = x + (w - content_w) / 2
    out = R(x, y, w, h, r, fill=bg)
    if ic:
        out += icon(ic, cx, y + h / 2 - 8, 16, fg, 1.7)
        cx += 24
    out += T(cx, y + h / 2 + size * 0.35, label, size, 600, fg)
    return out


def close_btn(cx, cy):
    return R(cx - 12, cy - 12, 24, 24, 12, fill=C['btn']) + icon('close', cx - 5, cy - 5, 10, C['fg'], 2.2)


def item_width(it):
    k = it[0]
    if k == 'icon':
        return 34
    if k == 'text':
        return tw(it[1], 14.5, 600) + 22
    if k == 'suggested':
        return tw(it[1], 14.5, 600) + 30
    if k == 'dropdown':
        return tw(it[1], 14.5, 600) + 62
    raise ValueError(k)


def draw_item(it, x):
    k = it[0]
    w = item_width(it)
    if k == 'icon':
        return icon(it[1], x + 9, 15, 16, C['fg'])
    if k == 'text':
        return T(x + 11, 28.5, it[1], 14.5, 600)
    if k == 'suggested':
        return R(x, 6, w, 34, 7, fill=C['accent']) + T(x + 15, 28.5, it[1], 14.5, 600, '#ffffff')
    if k == 'dropdown':
        return (icon(it[2], x + 10, 15, 16) + T(x + 34, 28.5, it[1], 14.5, 600)
                + icon('chev_down', x + w - 22, 17, 12, C['fg'], 2))


def header(x0, x1, title, subtitle=None, left=(), right=(), close=False, bg=None, line=True, ident='headerbar'):
    out = [R(x0, 0, x1 - x0, 47, fill=bg or C['header'])]
    if line:
        out.append(L(x0, 47.5, x1, 47.5, C['line']))
    cx = (x0 + x1) / 2
    if subtitle:
        out.append(T(cx, 22, title, 15, 700, anchor='middle'))
        out.append(T(cx, 39, subtitle, 12.5, 400, C['dim'], anchor='middle'))
    else:
        out.append(T(cx, 29, title, 15, 700, anchor='middle'))
    x = x0 + 6
    for it in left:
        out.append(draw_item(it, x))
        x += item_width(it) + 4
    x = x1 - 6
    if close:
        out.append(close_btn(x1 - 25, 23))
        x = x1 - 48
    for it in reversed(right):
        w = item_width(it)
        x -= w
        out.append(draw_item(it, x))
        x -= 6
    return G(ident, *out)


# ---------- photo placeholders ----------
PAL = {
    'sunset': dict(s1='#6d3b8f', s2='#f4a261', sun='#ffd166', back='#8a4a7c', front='#3b2149', style='hills'),
    'beach': dict(s1='#7cc6f2', s2='#dff3fd', sun='#fff4c2', back='#1f8a9d', front='#f1d3a0', style='sea'),
    'mountain': dict(s1='#8fb8ee', s2='#e6effb', sun='#ffffff', back='#8899b3', front='#556680', style='peaks'),
    'forest': dict(s1='#bfe3cf', s2='#f1f8f3', sun='#fff6d5', back='#5a9e6f', front='#2f6e4a', style='hills'),
    'city': dict(s1='#232448', s2='#6b4f8f', sun='#f5e6b8', back='#2e2f55', front='#17182e', style='city'),
    'gold': dict(s1='#f3c75f', s2='#fff1cc', sun='#ffffff', back='#d79a1c', front='#9b6a0c', style='hills'),
}


def photo(x, y, w, h, r, v, uid, filt=None, shift=0.0):
    p = PAL[v]
    out = [f'<defs><linearGradient id="sky-{uid}" x1="0" y1="0" x2="0" y2="1">'
           f'<stop offset="0" stop-color="{p["s1"]}"/><stop offset="1" stop-color="{p["s2"]}"/></linearGradient>'
           f'<clipPath id="clip-{uid}"><rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}"/></clipPath></defs>']
    f = f' filter="url(#{filt})"' if filt else ''
    out.append(f'<g id="photo-{uid}" clip-path="url(#clip-{uid})"><g{f}>')
    out.append(R(x, y, w, h, fill=f'url(#sky-{uid})'))
    sx = x + (0.7 - shift) * w
    st = p['style']
    if st == 'city':
        out.append(f'<circle cx="{sx:.1f}" cy="{y + .25 * h:.1f}" r="{.09 * min(w, h):.1f}" fill="{p["sun"]}"/>')
        bx = x
        heights = [.55, .35, .7, .45, .6, .3, .5]
        bw = w / len(heights)
        for i, hh in enumerate(heights):
            col = p['front'] if i % 2 else p['back']
            out.append(R(bx, y + (1 - hh) * h, bw + 1, hh * h, fill=col))
            for j in range(3):
                out.append(R(bx + bw * .3, y + (1 - hh) * h + 8 + j * h * .12, bw * .15, h * .04, fill=C['il_yellow'], opacity=.8))
            bx += bw
    else:
        out.append(f'<circle cx="{sx:.1f}" cy="{y + .36 * h:.1f}" r="{.12 * min(w, h):.1f}" fill="{p["sun"]}"/>')
        if st == 'hills':
            out.append(f'<path d="M{x} {y + .62 * h:.1f} Q{x + .25 * w:.1f} {y + .42 * h:.1f} {x + .5 * w:.1f} {y + .6 * h:.1f} '
                       f'T{x + w} {y + .55 * h:.1f} V{y + h} H{x} Z" fill="{p["back"]}"/>')
            c = .3 + shift
            out.append(f'<path d="M{x} {y + .8 * h:.1f} Q{x + c * w:.1f} {y + .6 * h:.1f} {x + (c + .3) * w:.1f} {y + .8 * h:.1f} '
                       f'T{x + w} {y + .74 * h:.1f} V{y + h} H{x} Z" fill="{p["front"]}"/>')
        elif st == 'sea':
            out.append(R(x, y + .58 * h, w, .42 * h, fill=p['back']))
            out.append(f'<path d="M{x} {y + .8 * h:.1f} Q{x + .5 * w:.1f} {y + .68 * h:.1f} {x + w} {y + .78 * h:.1f} '
                       f'V{y + h} H{x} Z" fill="{p["front"]}"/>')
        elif st == 'peaks':
            pts = [(0, .78), (.25, .32), (.45, .6), (.66, .26), (1, .72), (1, 1), (0, 1)]
            out.append('<polygon points="' + ' '.join(f'{x + a * w:.1f},{y + b * h:.1f}' for a, b in pts)
                       + f'" fill="{p["back"]}"/>')
            for (a, b) in [(.25, .32), (.66, .26)]:
                px, py = x + a * w, y + b * h
                out.append(f'<polygon points="{px:.1f},{py:.1f} {px - .06 * w:.1f},{py + .1 * h:.1f} '
                           f'{px + .06 * w:.1f},{py + .1 * h:.1f}" fill="#ffffff"/>')
            out.append(f'<path d="M{x} {y + .86 * h:.1f} Q{x + .4 * w:.1f} {y + .7 * h:.1f} {x + w} {y + .84 * h:.1f} '
                       f'V{y + h} H{x} Z" fill="{p["front"]}"/>')
    out.append('</g></g>')
    return ''.join(out)


def thumb(kind, x, y, s, uid):
    if kind.startswith('photo:'):
        return photo(x, y, s, s, 7, kind.split(':')[1], uid)
    cx, cy = x + s / 2, y + s / 2
    if kind == 'iso':
        return (R(x, y, s, s, 7, fill=C['ill_back']) + f'<circle cx="{cx}" cy="{cy}" r="{s * .32}" fill="{C["iso_disc"]}"/>'
                + f'<circle cx="{cx}" cy="{cy}" r="{s * .08}" fill="{C["ill_back"]}"/>')
    if kind == 'video':
        return (R(x, y, s, s, 7, fill='#3d3846') + f'<polygon points="{cx - 6},{cy - 8} {cx - 6},{cy + 8} {cx + 8},{cy}" fill="#ffffff"/>')
    if kind == 'zip':
        out = R(x, y, s, s, 7, fill=C['il_yellow_tint'])
        for i in range(5):
            out += R(cx - 3 + (i % 2) * 3, y + 6 + i * 5, 3, 3, fill=C['il_brown'])
        return out + R(cx - 4, y + s - 14, 8, 8, 2, fill=C['il_brown'])
    if kind == 'pdf':
        return R(x, y, s, s, 7, fill=C['red_tint']) + T(cx, cy + 4, 'PDF', 11, 700, C['il_red'], anchor='middle')
    if kind == 'audio':
        return (R(x, y, s, s, 7, fill=C['il_blue_tint'])
                + f'<circle cx="{cx - 3}" cy="{cy + 7}" r="4" fill="{C["il_blue"]}"/>'
                + R(cx, cy - 10, 2.2, 17, fill=C['il_blue']) + R(cx, cy - 10, 8, 3, fill=C['il_blue']))
    raise ValueError(kind)


def slider(x1, x2, y, frac, labels=None):
    kx = x1 + (x2 - x1) * frac
    out = [R(x1, y - 2, x2 - x1, 4, 2, fill=C['track']), R(x1, y - 2, kx - x1, 4, 2, fill=C['accent'])]
    if labels:
        n = len(labels)
        for i, lab in enumerate(labels):
            tx = x1 + (x2 - x1) * i / (n - 1)
            out.append(L(tx, y + 9, tx, y + 15, C['tick'], 1.5))
            anchor = 'start' if i == 0 else ('end' if i == n - 1 else 'middle')
            out.append(T(tx, y + 32, lab, 12.5, 600 if abs(i / (n - 1) - frac) < 1e-6 else 400,
                         C['accent_fg'] if abs(i / (n - 1) - frac) < 1e-6 else C['dim'], anchor=anchor))
    out.append(f'<circle cx="{kx:.1f}" cy="{y}" r="11" fill="#ffffff" stroke="#000006" stroke-opacity="0.12" filter="url(#card-shadow)"/>')
    return ''.join(out)


def tag(x, y, label, ic, bg, fg, size=12.5, anchor_right=False):
    w = tw(label, size, 600) * 1.06 + (36 if ic else 20)
    if anchor_right:
        x = x - w
    out = R(x, y, w, 26, 13, fill=bg)
    tx = x + 10
    if ic:
        out += icon(ic, x + 9, y + 6, 14, fg, 1.8)
        tx = x + 28
    return out + T(tx, y + 17.5, label, size, 600, fg), w


def bottom_bar(x0, x1, line1, line2, primary='Move to Trash'):
    y = H - 64
    out = [R(x0, y, x1 - x0, 64, fill=C['header']), L(x0, y + .5, x1, y + .5, C['line'])]
    out.append(T(x0 + 24, y + 28, line1, 15, 700))
    out.append(T(x0 + 24, y + 48, line2, 13, 600, C['success']))
    bw = 176
    out.append(pill(x1 - 24 - bw, y + 14, bw, 36, primary, 'destructive', 'trash'))
    out.append(pill(x1 - 24 - bw - 12 - 128, y + 14, 128, 36, 'Deselect All', 'flat'))
    return G('action-bar', *out)


# ---------- document wrapper ----------
def doc(title, desc, body):
    cw, ch = W + 2 * PAD, H + 2 * PAD
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<!--
  {desc}
  GNOME / libadwaita-style mockup. All text is live text; groups have readable ids.
  Colours follow libadwaita named colours ({'dark style' if DARK else 'light style'}): accent {C['accent']} (system accent;
  default blue), success {C['success']}, warning {C['warning']}, destructive {C['red']},
  window {C['window']}, sidebar {C['sidebar']}, text {C['fg']}. Palette colours appear only in illustrations.
  Font: Adwaita Sans (falls back to Inter / Cantarell).
-->
<svg xmlns="http://www.w3.org/2000/svg" width="{cw}" height="{ch}" viewBox="0 0 {cw} {ch}">
<title>{esc(title)}</title>
<defs>
  <clipPath id="window-clip"><rect x="0" y="0" width="{W}" height="{H}" rx="12"/></clipPath>
  <filter id="window-shadow" x="-10%" y="-10%" width="120%" height="120%"><feDropShadow dx="0" dy="6" stdDeviation="10" flood-color="#000000" flood-opacity="0.16"/></filter>
  <filter id="card-shadow" x="-10%" y="-20%" width="120%" height="150%"><feDropShadow dx="0" dy="1" stdDeviation="1.4" flood-color="#000006" flood-opacity="{C['shadow_op']}"/></filter>
  <filter id="float-shadow" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="6" stdDeviation="12" flood-color="#000000" flood-opacity="0.22"/></filter>
  <filter id="lowq" x="0" y="0" width="100%" height="100%"><feGaussianBlur stdDeviation="1.1"/><feColorMatrix type="saturate" values="0.7"/></filter>
  <filter id="lowq2" x="0" y="0" width="100%" height="100%"><feGaussianBlur stdDeviation="1.8"/><feColorMatrix type="saturate" values="0.5"/></filter>
  <filter id="lowq3" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="9"/><feColorMatrix type="saturate" values="0.25"/></filter>
</defs>
<rect id="backdrop" width="{cw}" height="{ch}" fill="{C['backdrop']}"/>
<g id="window" transform="translate({PAD},{PAD})">
  <rect width="{W}" height="{H}" rx="12" fill="{C['window']}" filter="url(#window-shadow)"/>
  <g clip-path="url(#window-clip)">
{body}
  </g>
  <rect width="{W}" height="{H}" rx="12" fill="none" stroke="{C['win_stroke']}" stroke-opacity="{C['win_stroke_op']}"/>
</g>
</svg>
'''


def save(name, title, desc, body):
    with open(os.path.join(OUT, name), 'w', encoding='utf-8') as f:
        f.write(doc(title, desc, body))


# =====================================================================
# 1. Welcome
# =====================================================================
def welcome_body():
    b = [R(0, 0, W, H, fill=C['window'])]
    b.append(header(0, W, 'Winnow', left=[('icon', 'plus')], right=[('icon', 'menu')], close=True))
    # status page illustration
    ill = [R(540, 160, 92, 116, 12, fill=C['ill_back']),
           R(568, 184, 92, 116, 12, fill=C['ill_doc'], stroke=C['ill_stroke'], sw=3)]
    for i, wl in enumerate([52, 60, 44, 56]):
        ill.append(R(586, 210 + i * 18, wl, 6, 3, fill=C['ill_line']))
    ill.append(f'<circle cx="660" cy="296" r="24" fill="{C["accent"]}"/>')
    ill.append(R(648, 287, 24, 4.5, 2.25, fill='#ffffff') + R(648, 300.5, 24, 4.5, 2.25, fill='#ffffff'))
    b.append(G('status-illustration', *ill))
    b.append(G('status-text',
               T(600, 360, 'Find Duplicate Files', 28, 800, anchor='middle'),
               T(600, 396, 'Add the folders you want to check. Identical files and similar photos', 15, 400, C['dim'], anchor='middle'),
               T(600, 418, 'are grouped so you can choose. Removed files go to the Trash, and you can put them back.', 15, 400, C['dim'], anchor='middle')))
    # Returning visit: last folders and settings are restored (Continue).
    b.append(G('continue-button', pill(495, 438, 210, 46, 'Continue', 'suggested', None, 15)))
    b.append(T(600, 502, 'Pictures, Downloads · Similar · Very similar', 13, 400, C['dim'], anchor='middle'))
    b.append(G('add-folders-button', pill(495, 518, 210, 40, 'Add Folders…', 'neutral', 'folder', 14.5)))
    X0, CW = 300, 600
    # saved sessions — reusable setups (folders, excludes, options)
    ss = [T(X0, 580, 'Saved Sessions', 15, 700),
          T(X0, 600, 'Open a setup you reuse — folders, roles and exclude patterns.', 13, 400, C['dim']),
          card(X0, 614, CW, 120)]
    srows = [('Downloads tidy-up', '2 folders · 4 excludes · Identical'),
             ('Photo drives', '3 folders · Keep on Pictures · Similar')]
    for i, (t, s) in enumerate(srows):
        ry = 614 + i * 60
        if i:
            ss.append(sep(X0, X0 + CW, ry))
        ss.append(icon('folder', X0 + 18, ry + 22, 16, C['dim'], 1.7))
        ss.append(T(X0 + 48, ry + 24, t, 15))
        ss.append(T(X0 + 48, ry + 44, s, 13, 400, C['dim']))
        ss.append(pill(X0 + CW - 168, ry + 14, 72, 32, 'Open', 'suggested', None, 13, 8))
        ss.append(icon('trash', X0 + CW - 36, ry + 22, 16, C['dim'], 1.6))
    b.append(G('saved-sessions', *ss))
    # recent scans — journal / restore
    rs = [T(X0, 754, 'Recent Scans', 15, 700),
          T(X0, 774, 'Restore puts files back from the Trash.', 13, 400, C['dim']),
          card(X0, 788, CW, 68)]
    rs.append(icon('history', X0 + 18, 810, 16, C['dim'], 1.7))
    rs.append(T(X0 + 48, 812, 'Pictures, Downloads', 15))
    rs.append(T(X0 + 48, 832, 'Identical · 2.1 GB in the Trash', 13, 400, C['dim']))
    rs.append(pill(X0 + CW - 128, 802, 84, 32, 'Restore', 'neutral', None, 13, 8))
    b.append(G('recent-scans', *rs))
    return b


def welcome():
    save('1-welcome.svg', 'Winnow — Welcome',
         'Screen 1: Welcome. Continue restores the last folders and scan settings; Add Folders starts or extends a setup.',
         '\n'.join(welcome_body()))


# =====================================================================
# 2. Scan setup
# =====================================================================
def setup():
    b = [R(0, 0, W, H, fill=C['window'])]
    b.append(header(0, W, 'New Scan', left=[('icon', 'back')],
                    right=[('text', 'Save Session…'), ('suggested', 'Start Scan'), ('icon', 'menu')],
                    close=True))
    X0, CW = 280, 640
    # --- folders
    f = [T(X0, 95, 'Folders to Scan', 15, 700)]
    f.append(icon('plus', X0 + CW - 112, 82, 14, C['fg'], 2))
    f.append(T(X0 + CW - 92, 95, 'Add Folder', 14.5, 600))
    f.append(card(X0, 108, CW, 168))
    folders = [('Pictures', '~/Pictures', True), ('Downloads', '~/Downloads', False),
               ('PhoneBackup', '/media/usb/PhoneBackup', False)]
    for i, (t, p, prot) in enumerate(folders):
        ry = 108 + i * 56
        if i:
            f.append(sep(X0, X0 + CW, ry))
        f.append(icon('folder', X0 + 18, ry + 20, 18, C['dim'], 1.5))
        f.append(T(X0 + 52, ry + 25, t, 15))
        f.append(T(X0 + 52, ry + 44, p, 13, 400, C['dim'], family=MONO))
        f.append(icon('close', X0 + CW - 34, ry + 21, 14, C['dim'], 1.8))
        role = {'Pictures': 0, 'Downloads': 2}.get(t, 1)
        cols = (C['raised'], C['fg'])
        f.append(segmented(X0 + CW - 60 - 240, ry + 12, 240, 32, ['Keep', 'Normal', 'Clean up'], role, cols, 13))
    f.append(T(X0, 298, 'Keep folders are never touched · Clean up folders lose their duplicates first.', 13, 400, C['dim']))
    b.append(G('folders-group', *f))
    # --- excludes
    e = [T(X0, 336, 'Exclude', 15, 700),
         T(X0, 356, 'Matching files and folders are skipped. Use * for any name and ** for any depth.', 13, 400, C['dim']),
         card(X0, 370, CW, 200)]
    pats = [('**/node_modules', 'Matches 14 folders'), ('**/.git', 'Matches 37 folders'), ('*.tmp', 'Matches 203 files')]
    for i, (p, hint) in enumerate(pats):
        ry = 370 + i * 50
        if i:
            e.append(sep(X0, X0 + CW, ry))
        e.append(T(X0 + 18, ry + 30, p, 14, 400, family=MONO))
        e.append(T(X0 + CW - 52, ry + 30, hint, 13, 400, C['dim'], anchor='end'))
        e.append(icon('close', X0 + CW - 34, ry + 18, 14, C['dim'], 1.8))
    ry = 370 + 150
    e.append(sep(X0, X0 + CW, ry))
    e.append(icon('plus', X0 + 18, ry + 18, 14, C['faint'], 2))
    e.append(T(X0 + 42, ry + 30, 'Add a pattern, e.g. ~/Videos/Old*', 14, 400, C['faint'], family=MONO))
    # suggestion chips
    e.append(T(X0, 599, 'Suggestions', 13, 600, C['dim']))
    cx = X0 + 92
    for lab in ['.cache', 'Trash', '*.part', '__pycache__', 'Steam']:
        w = tw(lab, 13, 400) * 1.08 + 38
        e.append(R(cx, 580, w, 28, 14, fill=C['btn']))
        e.append(icon('plus', cx + 10, 588, 12, C['fg'], 2))
        e.append(T(cx + 27, 599, lab, 13, 400, family=MONO))
        cx += w + 8
    b.append(G('exclude-group', *e))
    # --- find mode
    m = [T(X0, 646, 'Find', 15, 700), card(X0, 660, CW, 208)]
    sx, sw_ = X0 + 12, CW - 24
    m.append(R(sx, 672, sw_, 40, 9, fill=C['btn']))
    half = sw_ / 2
    m.append(R(sx + half + 3, 675, half - 6, 34, 7, fill=C['raised'], extra=' filter="url(#card-shadow)"'))
    for i, (lab, ic) in enumerate([('Identical Files', 'doc'), ('Similar Images', 'image')]):
        cxm = sx + half * i + half / 2
        wl = tw(lab, 14.5, 600) + 24
        col = C['fg'] if i == 1 else C['dim']
        m.append(icon(ic, cxm - wl / 2, 684, 16, col, 1.6))
        m.append(T(cxm - wl / 2 + 24, 697, lab, 14.5, 600, col))
    m.append(sep(X0, X0 + CW, 724))
    m.append(T(X0 + 18, 752, 'Similarity', 15))
    m.append(T(X0 + CW - 18, 752, 'Only for Similar Images', 13, 400, C['dim'], anchor='end'))
    m.append(slider(X0 + 24, X0 + CW - 24, 774, 0.5, ['Identical', 'Nearly identical', 'Very similar', 'Similar', 'Loosely similar']))
    m.append(sep(X0, X0 + CW, 816))
    m.append(T(X0 + 18, 838, 'Advanced Options', 15))
    m.append(T(X0 + 18, 857, 'This scan, from Preferences · 1 KB min · Hidden off · One disk · No symlinks', 13, 400, C['dim']))
    m.append(icon('chev_down', X0 + CW - 34, 836, 14, C['dim'], 1.8))
    b.append(G('find-group', *m))
    save('2-scan-setup.svg', 'Winnow — Scan Setup', 'Screen 2: Scan setup (folders, excludes, mode, threshold)', '\n'.join(b))


# =====================================================================
# 3. Scanning
# =====================================================================
def scanning_body():
    b = [R(0, 0, W, H, fill=C['window'])]
    # Results goes back to the review page and leaves the scan running. Cancel is what stops it.
    b.append(header(0, W, 'Scanning…', left=[('icon', 'back'), ('text', 'Results')],
                    right=[('text', 'Pause'), ('text', 'Cancel')], close=True))
    X0, CW = 320, 560
    circ = 2 * 3.14159 * 52
    ring = [f'<circle cx="600" cy="160" r="52" fill="none" stroke="{C["track2"]}" stroke-width="9"/>',
            f'<circle cx="600" cy="160" r="52" fill="none" stroke="{C["accent"]}" stroke-width="9" stroke-linecap="round" '
            f'stroke-dasharray="{circ * .61:.1f} {circ:.1f}" transform="rotate(-90 600 160)"/>',
            T(600, 170, '61%', 26, 800, anchor='middle')]
    b.append(G('progress-ring', *ring))
    b.append(G('stage-text',
               T(600, 262, 'Checking file contents', 22, 800, anchor='middle'),
               T(600, 288, 'Step 3 of 4 · about 2 minutes left', 14, 400, C['dim'], anchor='middle'),
               T(600, 314, '~/Pictures/2023/Goa/IMG_20231114_181202.jpg', 12, 400, C['faint'], anchor='middle', family=MONO)))
    st = [card(X0, 344, CW, 224)]
    steps = [('done', 'Finding files', '148,220 files'), ('done', 'Comparing sizes', '9,412 possible matches'),
             ('active', 'Checking contents', '5,730 of 9,412'), ('todo', 'Grouping results', 'Waiting')]
    for i, (s, t, v) in enumerate(steps):
        ry = 344 + i * 56
        if i:
            st.append(sep(X0, X0 + CW, ry))
        cx, cy = X0 + 28, ry + 28
        if s == 'done':
            st.append(f'<circle cx="{cx}" cy="{cy}" r="11" fill="{C["success_bg"]}"/>' + icon('check', cx - 6, cy - 6, 12, '#ffffff', 2.6))
        elif s == 'active':
            st.append(f'<circle cx="{cx}" cy="{cy}" r="10" fill="none" stroke="{C["accent_tint"]}" stroke-width="3"/>')
            st.append(f'<circle cx="{cx}" cy="{cy}" r="10" fill="none" stroke="{C["accent"]}" stroke-width="3" '
                      f'stroke-linecap="round" stroke-dasharray="20 63" transform="rotate(-90 {cx} {cy})"/>')
        else:
            st.append(f'<circle cx="{cx}" cy="{cy}" r="10" fill="none" stroke="{C["todo"]}" stroke-width="2"/>')
        st.append(T(X0 + 56, ry + 33, t, 15, 700 if s == 'active' else 400, C['fg'] if s != 'todo' else C['dim']))
        st.append(T(X0 + CW - 20, ry + 33, v, 14, 400, C['accent_fg'] if s == 'active' else C['dim'], anchor='end'))
    b.append(G('steps', *st))
    tiles = [('1,206', 'duplicates found', C['fg']), ('412', 'groups', C['fg']), ('4.8 GB', 'can be freed', C['fg'])]
    tw_ = (CW - 32) / 3
    tl = []
    for i, (n, lab, col) in enumerate(tiles):
        tx = X0 + i * (tw_ + 16)
        tl.append(card(tx, 592, tw_, 92))
        tl.append(T(tx + tw_ / 2, 638, n, 28, 800, col, anchor='middle'))
        tl.append(T(tx + tw_ / 2, 664, lab, 13, 400, C['dim'], anchor='middle'))
    b.append(G('live-stats', *tl))
    note = 'Feel free to switch apps — you’ll get a notification when the scan finishes.'
    nw = tw(note, 13.5) + 24
    b.append(G('review-results', pill(475, 708, 250, 40, 'Review results so far', 'suggested')))
    b.append(G('footer-notes',
               icon('bell', 600 - nw / 2, 768, 16, C['dim'], 1.6),
               T(600 - nw / 2 + 24, 781, note, 13.5, 400, C['dim']),
               icon('warning', 468, 800, 15, C['warning'], 1.6),
               f'<text x="490" y="812" font-family="{FONT}" font-size="13.5">'
               f'<tspan fill="{C["warning"]}">3 files couldn’t be read · </tspan>'
               f'<tspan fill="{C["warning"]}" font-weight="700">Details</tspan></text>'))
    return b


def scanning():
    save('3-scanning.svg', 'Winnow — Scanning', 'Screen 3: Scan in progress with named stages', '\n'.join(scanning_body()))


# =====================================================================
# Sidebar used by results screens
# =====================================================================
def sidebar(big, after, line2, rows, sel, sort_label='Largest savings first', warn=None):
    s = [R(0, 0, SW, H, fill=C['sidebar'])]
    # One search field below. A second search button in the header is not used.
    s.append(header(0, SW, 'Results', left=[('icon', 'back')], right=[],
                    bg=C['sidebar'], line=False, ident='sidebar-header'))
    s.append(card(12, 59, 336, 108 if warn else 92))
    s.append(f'<text x="28" y="96" font-family="{FONT}"><tspan font-size="26" font-weight="800" fill="{C["fg"]}">{esc(big)}</tspan>'
             f'<tspan font-size="15" fill="{C["fg"]}" dx="8">{esc(after)}</tspan></text>')
    if warn:
        s.append(T(28, 120, line2, 13, 400, C['dim']))
        s.append(icon('warning', 28, 130, 13, C['warning'], 1.6))
        s.append(T(46, 142, warn, 12.5, 700, C['warning']))
    else:
        s.append(T(28, 128, line2, 13, 400, C['dim']))
    shift = 20 if warn else 0
    s.append(R(12, 163 + shift, 336, 36, 8, fill=C['entry']))
    s.append(icon('search', 24, 173 + shift, 16, C['dim']))
    s.append(T(50, 186 + shift, 'Search files', 14.5, 400, C['faint']))
    s.append(icon('sort', 18, 212 + shift, 14, C['dim'], 1.6))
    s.append(T(38, 224 + shift, sort_label, 12.5, 600, C['dim']))
    s.append(icon('chev_down', 38 + tw(sort_label, 12.5, 600) + 4, 214 + shift, 11, C['dim'], 2))
    y = 236 + shift
    for i, row in enumerate(rows):
        name, kind, sub, size, nsel = row[:5]
        flag = row[5] if len(row) > 5 else None
        if i == sel:
            s.append(R(6, y + 2, SW - 12, 56, 8, fill=C['select']))
        s.append(thumb(kind, 16, y + 10, 40, f'sb{i}'))
        s.append(T(68, y + 27, name, 14.5, 600 if i == sel else 400))
        s.append(T(68, y + 46, sub, 12.5, 400, C['dim']))
        s.append(T(SW - 16, y + 27, size, 13.5, 700, anchor='end'))
        if flag == 'review':
            label = 'Needs review'
            s.append(icon('warning', SW - 16 - tw(label, 12, 600) - 18, y + 34, 13, C['warning'], 1.6))
            s.append(T(SW - 16, y + 46, label, 12, 600, C['warning'], anchor='end'))
        elif flag == 'scanning':
            label = 'Still scanning'
            s.append(icon('warning', SW - 16 - tw(label, 12, 600) - 18, y + 34, 13, C['warning'], 1.6))
            s.append(T(SW - 16, y + 46, label, 12, 600, C['warning'], anchor='end'))
        elif nsel:
            s.append(T(SW - 16, y + 46, f'{nsel} selected', 12, 600, C['accent_fg'], anchor='end'))
        y += 60
    s.append(L(SW - .5, 0, SW - .5, H, C['divider']))
    return G('sidebar', *s)


# =====================================================================
# 4. Results — identical files
# =====================================================================
def results_body(sb=None, subtitle='Group 5 of 412', bar=('23 files selected', '3.4 GB will be freed'),
                 hardlink='unavailable', show_bar=True, scanning_note=False, same_disk=False):
    b = [R(0, 0, W, H, fill=C['window'])]
    rows = [('ubuntu-24.04-desktop.iso', 'iso', '2 copies · 5.7 GB each', '5.7 GB', 1),
            ('Wedding_Highlights.mp4', 'video', '2 copies · 1.4 GB each', '1.4 GB', 1),
            ('Project_Backup_Final.zip', 'zip', '3 copies · 380 MB each', '760 MB', 2),
            ('Lecture_Week3.mkv', 'video', '2 copies · 512 MB each', '512 MB', 1),
            ('IMG_2041.jpg', 'photo:sunset', '3 copies · 16 MB each', '32 MB', 2),
            ('Thesis_Draft.pdf', 'pdf', '4 copies · 8.1 MB each', '24.3 MB', 3),
            ('Album_Mix_2024.mp3', 'audio', '3 copies · 9.6 MB each', '19.2 MB', 0, 'review'),
            ('DSC_0457.jpg', 'photo:mountain', '2 copies · 14 MB each', '14 MB', 0),
            ('Brochure_Print.pdf', 'pdf', '2 copies · 6.2 MB each', '6.2 MB', 0),
            ('Screen Recording.webm', 'video', '2 copies · 5.9 MB each', '5.9 MB', 0)]
    b.append(sb or sidebar('4.8 GB', 'can be freed', '1,206 duplicates in 412 groups', rows, 4,
                           warn='3 need review'))
    b.append(header(SW, W, 'IMG_2041.jpg', subtitle,
                    right=[('dropdown', 'Smart Select', 'wand'), ('icon', 'menu')], close=True, ident='content-header'))
    X0, CW = SW + 32, W - SW - 64
    hero = [photo(X0, 76, 176, 132, 12, 'sunset', 'hero'),
            T(X0 + 200, 106, 'IMG_2041.jpg', 22, 800),
            T(X0 + 200, 132, 'JPEG image · 8064 × 6048 · 16.0 MB', 14, 400, C['dim']),
            T(X0 + 200, 156, '3 identical copies — removing 2 frees 32.0 MB', 14, 600, C['success']),
            pill(X0 + 200, 172, 112, 34, 'Preview', 'neutral', 'eye', 14, 7),
            pill(X0 + 322, 172, 128, 34, 'Open With…', 'neutral', None, 14, 7)]
    b.append(G('group-summary', *hero))
    cp = [T(X0, 250, 'Copies', 15, 700),
          T(X0 + CW, 250, 'Tick the copies you want to remove', 13, 400, C['dim'], anchor='end'),
          card(X0, 264, CW, 216)]
    # The Pictures copy and the USB copy share a timestamp, so the date is not the reason.
    third = (False, True, '~/Desktop/', 'IMG_2041.jpg', 'Modified 14 Nov 2024, 18:12 · Same date as the kept copy')
    if not same_disk:
        third = (False, True, '/media/usb/PhoneBackup/DCIM/Camera/', 'IMG_2041.jpg',
                 'Modified 14 Nov 2024, 18:12 · Same date as the kept copy')
    copies = [(True, False, '~/Pictures/2024/Goa Trip/', 'IMG_2041.jpg', 'Modified 14 Nov 2024, 18:12'),
              (False, True, '~/Downloads/', 'IMG_2041.jpg', 'Modified 2 Jan 2025, 09:40 · Newest copy'),
              third]
    for i, (prot, chk, d, n, sub) in enumerate(copies):
        ry = 264 + i * 72
        if i:
            cp.append(sep(X0, X0 + CW, ry))
        if prot:
            cp.append(f'<circle cx="{X0 + 30}" cy="{ry + 36}" r="13" fill="{C["btn"]}"/>')
            cp.append(icon('lock', X0 + 23, ry + 29, 14, C['fg'], 1.8))
        else:
            cp.append(checkbox(X0 + 20, ry + 26, chk))
        cp.append(f'<text x="{X0 + 58}" y="{ry + 32}" font-family="{FONT}" fill="{C["fg"]}" font-size="14.5">'
                  f'<tspan fill="{C["dim"]}">{esc(d)}</tspan><tspan fill="{C["fg"]}" font-weight="700">{esc(n)}</tspan></text>')
        cp.append(T(X0 + 58, ry + 52, sub, 13, 400, C['dim']))
        if prot:
            kept, _ = tag(X0 + CW - 18, ry + 23, 'Kept: Keep folder', 'lock', C['success_tint'], C['success'],
                          anchor_right=True)
            cp.append(kept)
        else:
            cp.append(icon('external', X0 + CW - 36, ry + 28, 16, C['dim'], 1.6))
    b.append(G('copies-list', *cp))
    notes = [icon('info', X0, 500, 16, C['dim'], 1.6),
             T(X0 + 24, 513, 'At least one copy in every group is always kept. Copies in Keep folders can’t be selected.', 13, 400, C['dim'])]
    if scanning_note:
        notes.append(T(X0, 536, 'This group is finished, so it can go to the Trash. Groups still growing are left alone.', 13, 400, C['dim']))
    b.append(G('safety-note', *notes))
    link_sub = ('Not available — selected copies are on different disks' if hardlink == 'unavailable'
                else 'Frees the space on this disk. Every path keeps working. This can’t be undone.')
    oo = [T(X0, 566, 'Instead of Moving to Trash', 15, 700), card(X0, 580, CW, 128)]
    opts = [('link', 'Replace Copies with Hard Links', link_sub, hardlink == 'unavailable'),
            ('move', 'Move to a Folder…', 'Moves the selected copies out of their folders into one place', False)]
    for i, (ic, t, s, disabled) in enumerate(opts):
        ry = 580 + i * 64
        if i:
            oo.append(sep(X0, X0 + CW, ry))
        col = C['dim'] if disabled else C['fg']
        oo.append(icon(ic, X0 + 20, ry + 24, 16, col, 1.6))
        oo.append(T(X0 + 52, ry + 28, t, 15, 400, col))
        oo.append(T(X0 + 52, ry + 47, s, 13, 400, C['dim']))
        if not disabled:
            oo.append(icon('chev_right', X0 + CW - 32, ry + 25, 14, C['dim'], 1.8))
    b.append(G('alternative-actions', *oo))
    if show_bar:
        b.append(bottom_bar(SW, W, *bar))
    return b


def results():
    save('4-results.svg', 'Winnow — Results', 'Screen 4: Results for identical files (split view)', '\n'.join(results_body()))


# =====================================================================
# 5. Similar images
# =====================================================================
def similar_rows():
    return [('Beach_Day_001.jpg', 'photo:beach', '6 photos · 92–98% alike', '18.6 MB', 0),
            ('DSC_1120.jpg', 'photo:mountain', '5 photos · 90–96% alike', '12.2 MB', 0),
            ('IMG_0877.jpg', 'photo:forest', '3 photos · 94–99% alike', '9.8 MB', 1),
            ('Night_Skyline.jpg', 'photo:city', '4 photos · 89–95% alike', '6.0 MB', 0),
            ('IMG_3301.jpg', 'photo:sunset', '4 photos · 94–97% alike', '3.4 MB', 2),
            ('Diwali_Lamps.jpg', 'photo:gold', '3 photos · 91–93% alike', '2.9 MB', 0),
            ('PXL_20250102.jpg', 'photo:beach', '2 photos · 97% alike', '2.2 MB', 0),
            ('IMG_1450.jpg', 'photo:forest', '2 photos · 95% alike', '1.6 MB', 0),
            ('Screenshot_041.png', 'photo:city', '2 photos · 99% alike', '1.1 MB', 0),
            ('DSC_0099.jpg', 'photo:mountain', '2 photos · 90% alike', '0.8 MB', 0)]


def undo_toast(text='4 photos moved to Trash'):
    """Toast just above the action bar, with a gap so it does not cover the page."""
    tww = 340
    tx = SW + (W - SW) / 2 - tww / 2
    ty = H - 64 - 16 - 46
    return G('toast', R(tx, ty, tww, 46, 23, fill=C['toast'], extra=' filter="url(#float-shadow)"'),
             T(tx + 22, ty + 28, text, 14.5, 400, '#ffffff'),
             R(tx + tww - 84, ty + 7, 70, 32, 16, fill='#ffffff', opacity=.15),
             T(tx + tww - 49, ty + 28, 'Undo', 14.5, 700, '#ffffff', anchor='middle'))


def similar_body(show_bar=True):
    b = [R(0, 0, W, H, fill=C['window'])]
    b.append(sidebar('1.2 GB', 'can be freed', '312 similar photos in 86 groups', similar_rows(), 4))
    b.append(header(SW, W, '4 Similar Photos', 'Group 5 of 86',
                    right=[('text', 'Compare'), ('dropdown', 'Smart Select', 'wand'), ('icon', 'menu')],
                    close=True, ident='content-header'))
    X0, CW = SW + 32, W - SW - 64
    tb = [T(X0, 78, 'Similarity', 14.5, 700),
          slider(X0 + 92, X0 + 420, 73, 1 / 3),
          T(X0 + 438, 78, 'Very similar', 14.5, 700, C['accent_fg']),
          T(X0 + CW, 78, 'Groups update instantly', 13, 400, C['faint'], anchor='end'),
          L(SW, 108.5, W, 108.5, C['line'])]
    b.append(G('similarity-toolbar', *tb))
    b.append(G('safety-note',
               icon('info', X0, 124, 16, C['dim'], 1.6),
               T(X0 + 24, 137, 'One photo in each group is always kept. Ticks stay put when the slider moves.', 13, 400, C['dim'])))
    # Sort stays above the grid. The grid scrolls; this row does not.
    # The kept photo stays in the first cell so it is not scrolled away.
    sort_label = 'Best quality first'
    b.append(G('photo-sort',
               icon('sort', X0, 156, 14, C['dim'], 1.6),
               T(X0 + 22, 168, sort_label, 13.5, 600),
               icon('chev_down', X0 + 22 + tw(sort_label, 13.5, 600) + 6, 158, 12, C['dim'], 2),
               T(X0 + CW, 168, 'Kept photo stays first', 12.5, 400, C['faint'], anchor='end')))
    # Every card is inside "Very similar" (94–97%). The keeper has no checkbox.
    cards = [('IMG_3301.jpg', '4032 × 3024 · 3.1 MB', 'kept', False, None, 0.0),
             ('IMG_3301 (1).jpg', '1920 × 1440 · 240 KB', '97% alike', True, 'lowq', 0.0),
             ('WhatsApp Image 2025…', '1600 × 1200 · 182 KB', '95% alike', True, 'lowq2', 0.0),
             ('IMG_3302.jpg', '2016 × 1512 · 900 KB', '94% alike', False, None, 0.05)]
    cw = (CW - 48) / 4
    gr = []
    for i, (n, meta, badge, chk, filt, shift) in enumerate(cards):
        cx = X0 + i * (cw + 16)
        cy = 188
        kept = badge == 'kept'
        gr.append(card(cx, cy, cw, 248, 12, C['accent'] if chk else None, 2.5 if chk else 1))
        gr.append(photo(cx + 8, cy + 8, cw - 16, 148, 8, 'sunset', f'card{i}', filt, shift))
        if kept:
            gr.append(R(cx + 14, cy + 14, 30, 30, 8, fill='#000000', opacity=0.45))
            gr.append(icon('lock', cx + 21, cy + 21, 16, '#ffffff', 1.8))
        else:
            gr.append(check_on_photo(cx + 18, cy + 18, chk))
        gr.append(T(cx + 12, cy + 180, n, 13.5, 700))
        gr.append(T(cx + 12, cy + 198, meta, 12, 400, C['dim']))
        if kept:
            t, _ = tag(cx + 12, cy + 208, 'Kept: best quality', None, C['success_tint'], C['success'], 12)
        else:
            t, _ = tag(cx + 12, cy + 208, badge, None, C['btn'], C['dim'], 12)
        gr.append(t)
    b.append(G('photo-grid', *gr))
    if show_bar:
        b.append(undo_toast())
        b.append(bottom_bar(SW, W, '2 photos selected', '422 KB will be freed'))
    return b


def similar():
    save('5-similar-images.svg', 'Winnow — Similar Images',
         'Screen 5: Similar-image group. The grid is the page; Compare opens the compare page. One photo is kept and cannot be selected.',
         '\n'.join(similar_body()))


def compare():
    """Pushed page: a real 100% crop beside a visibly softer, lower-resolution photo."""
    b = [R(0, 0, W, H, fill=C['window'])]
    b.append(sidebar('1.2 GB', 'can be freed', '312 similar photos in 86 groups', similar_rows(), 4))
    b.append(header(SW, W, 'Compare', 'Back returns to the group',
                    left=[('icon', 'back'), ('text', 'Group')],
                    right=[('icon', 'menu')], close=True, ident='content-header'))
    X0, CW = SW + 16, W - SW - 32
    # Leave a clear gap above the toast so the captions are not covered.
    PY, PH = 60, H - 64 - 16 - 46 - 40 - 60
    mid = X0 + CW / 2
    b.append(f'<defs><clipPath id="cmp-left"><rect x="{X0}" y="{PY}" width="{CW / 2}" height="{PH}" rx="12"/></clipPath>'
             f'<clipPath id="cmp-right"><rect x="{mid}" y="{PY}" width="{CW / 2}" height="{PH}" rx="12"/></clipPath></defs>')
    # Left is a 100% crop (the sun fills the pane). Right is the whole lower-resolution
    # frame, letterboxed, so the difference is visible even when blur filters are subtle.
    left = photo(X0 - CW * 0.22, PY - PH * 0.28, CW * 0.95, PH * 1.55, 0, 'sunset', 'cmpA')
    pane_w = CW / 2
    pw, ph = pane_w * 0.62, PH * 0.55
    rx = mid + (pane_w - pw) / 2
    ry = PY + (PH - ph) / 2 - 10
    right = photo(rx, ry, pw, ph, 6, 'sunset', 'cmpB', 'lowq3')
    b.append(G('compare-view',
               f'<g clip-path="url(#cmp-left)">{left}</g>',
               f'<g clip-path="url(#cmp-right)">{R(mid, PY, pane_w, PH, fill="#241828")}{right}</g>',
               L(mid, PY, mid, PY + PH, '#ffffff', 3),
               f'<circle cx="{mid}" cy="{PY + PH / 2}" r="19" fill="#ffffff" filter="url(#card-shadow)"/>',
               icon('back', mid - 13, PY + PH / 2 - 6, 12, '#2e2e32', 2.2),
               icon('chev_right', mid + 1, PY + PH / 2 - 6, 12, '#2e2e32', 2.2)))
    la, lb = 'IMG_3301.jpg · 100% crop', 'WhatsApp Image · 1600 × 1200 · softer'
    wa, wb = tw(la, 12.5, 600) + 20, tw(lb, 12.5, 600) + 20
    b.append(G('compare-labels',
               R(X0 + 12, PY + 12, 78, 28, 14, fill='#000000', opacity=.55),
               icon('zoom', X0 + 22, PY + 19, 14, '#ffffff', 1.8),
               T(X0 + 42, PY + 31, '100%', 12.5, 700, '#ffffff'),
               R(X0 + 12, PY + PH - 40, wa, 28, 14, fill='#000000', opacity=.55),
               T(X0 + 22, PY + PH - 21, la, 12.5, 600, '#ffffff'),
               R(X0 + CW - 12 - wb, PY + PH - 40, wb, 28, 14, fill='#000000', opacity=.55),
               T(X0 + CW - 22, PY + PH - 21, lb, 12.5, 600, '#ffffff', anchor='end')))
    b.append(undo_toast())
    b.append(bottom_bar(SW, W, '2 photos selected', '422 KB will be freed'))
    save('5-compare.svg', 'Winnow — Compare',
         'Screen 5 compare page: 100% crop of the kept photo beside a visibly softer lower-resolution photo. Back returns to the group.',
         '\n'.join(b))


# =====================================================================
# 6. Confirm dialog
# =====================================================================
def confirm():
    # Same disk, so hard links are available. The mixed-disk case is the disabled row on screen 4.
    b = results_body(show_bar=False, same_disk=True, hardlink='available')
    b.append(R(0, 0, W, H, fill='#000000', opacity=.32))
    DX, DY, DW, DH = 360, 248, 480, 400
    d = [R(DX, DY, DW, DH, 18, fill=C['dialog'], extra=' filter="url(#float-shadow)"'),
         T(600, DY + 48, 'Replace 23 Copies with Hard Links?', 20, 800, anchor='middle'),
         T(600, DY + 80, 'Frees 3.4 GB. Every path keeps working, but editing', 15, 400, C['dim'], anchor='middle'),
         T(600, DY + 101, 'one copy changes all of them. This can’t be undone.', 15, 400, C['dim'], anchor='middle'),
         R(DX + 24, DY + 122, DW - 48, 104, 12, fill=C['inset'])]
    lines = [('folder', 'Downloads', '14 copies · 2.1 GB', C['fg']),
             ('folder', 'Desktop', '9 copies · 1.3 GB', C['fg']),
             ('lock', 'Pictures (Keep folder)', 'left unchanged', C['dim'])]
    for i, (ic, a, bb, col) in enumerate(lines):
        ly = DY + 140 + i * 28
        d.append(icon(ic, DX + 42, ly, 15, col, 1.6))
        d.append(T(DX + 66, ly + 12, a, 14, 600, col))
        d.append(T(DX + DW - 42, ly + 12, bb, 14, 400, C['dim'], anchor='end'))
    d.append(icon('info', DX + 24, DY + 246, 15, C['dim'], 1.6))
    d.append(T(DX + 46, DY + 258, 'Files on other disks can’t be hard-linked.', 13.5, 600, C['dim']))
    bw = (DW - 48 - 12) / 2
    d.append(pill(DX + 24, DY + DH - 68, bw, 44, 'Cancel', 'neutral', None, 15, 12))
    d.append(pill(DX + 36 + bw, DY + DH - 68, bw, 44, 'Replace', 'destructive', None, 15, 12))
    b.append(G('alert-dialog', *d))
    save('6-confirm-dialog.svg', 'Winnow — Confirm',
         'Screen 6: Confirmation when every selected copy is on one disk. Files on other disks cannot be hard-linked. Move to Trash uses Undo instead.',
         '\n'.join(b))


# =====================================================================
# 7. Smart Select dialog
# =====================================================================
def segmented(x, y, w, h, labels, sel, sel_colors=None, size=13.5):
    out = [R(x, y, w, h, 9, fill=C['btn'])]
    n = len(labels)
    sw_ = (w - 6) / n
    for i, lab in enumerate(labels):
        sx = x + 3 + i * sw_
        if i == sel:
            bg, fg = (sel_colors or (C['raised'], C['fg']))
            out.append(R(sx, y + 3, sw_, h - 6, 7, fill=bg, extra=' filter="url(#card-shadow)"'))
            out.append(T(sx + sw_ / 2, y + h / 2 + size * .35, lab, size, 700, fg, anchor='middle'))
        else:
            out.append(T(sx + sw_ / 2, y + h / 2 + size * .35, lab, size, 600, C['dim'], anchor='middle'))
    return ''.join(out)


def handle(x, y):
    return ''.join(f'<circle cx="{x + dx}" cy="{y + dy}" r="1.6" fill="{C["faint"]}"/>'
                   for dx in (0, 6) for dy in (0, 6, 12))


def smart_select(fname, mode, presets, rules, add_hint, sel_text, free_text, warn, desc, background):
    b = background()
    b.append(R(0, 0, W, H, fill='#000000', opacity=.32))
    # Fits inside the window with a margin. The page behind has no action bar, so Trash does not sit under the dialog.
    DX, DY, DW, DH = 400, 56, 720, 808
    X0, CW = DX + 24, DW - 48
    d = [R(DX, DY, DW, DH, 18, fill=C['dialog_bg'], extra=' filter="url(#float-shadow)"'),
         f'<path d="M{DX} {DY + 47}V{DY + 18}Q{DX} {DY} {DX + 18} {DY}H{DX + DW - 18}Q{DX + DW} {DY} {DX + DW} {DY + 18}V{DY + 47}Z" fill="{C["dialog"]}"/>',
         L(DX, DY + 47.5, DX + DW, DY + 47.5, C['line']),
         T(DX + DW / 2, DY + 22, 'Smart Select', 15, 700, anchor='middle'),
         T(DX + DW / 2, DY + 39, mode, 12.5, 400, C['dim'], anchor='middle'),
         close_btn(DX + DW - 25, DY + 23)]
    # presets
    d.append(T(X0, DY + 76, 'Preset', 13, 700, C['dim']))
    d.append(segmented(X0 + 58, DY + 58, CW - 58, 36, presets, 0))
    # row height adapts so longer rule lists still fit
    rh = 52 if len(rules) <= 5 else 48
    fh = 52 if len(rules) <= 5 else 48
    # folder roles
    fy = DY + 135
    d.append(T(X0, fy, 'Folder Roles', 15, 700))
    d.append(T(X0 + CW, fy, 'Keep = never removed · Clean up = removed first', 12.5, 400, C['dim'], anchor='end'))
    d.append(card(X0, fy + 12, CW, 3 * fh))
    roles = [('Pictures', '~/Pictures', 0), ('Downloads', '~/Downloads', 2), ('PhoneBackup', '/media/usb/PhoneBackup', 1)]
    role_cols = {k: (C['raised'], C['fg']) for k in range(3)}
    for i, (t, p, r) in enumerate(roles):
        ry = fy + 12 + i * fh
        if i:
            d.append(sep(X0, X0 + CW, ry))
        d.append(icon('folder', X0 + 16, ry + fh / 2 - 9, 18, C['dim'], 1.5))
        d.append(T(X0 + 48, ry + fh / 2 - 3, t, 15))
        d.append(T(X0 + 48, ry + fh / 2 + 15, p, 12.5, 400, C['dim'], family=MONO))
        d.append(segmented(X0 + CW - 14 - 270, ry + fh / 2 - 16, 270, 32, ['Keep', 'Normal', 'Clean up'], r, role_cols[r], 13))
    # rules
    ry0 = fy + 12 + 3 * fh + 28
    d.append(T(X0, ry0, 'Keep the Copy That…', 15, 700))
    d.append(T(X0 + CW, ry0, 'Drag to reorder · first rule wins, the next breaks ties', 12.5, 400, C['dim'], anchor='end'))
    d.append(card(X0, ry0 + 12, CW, len(rules) * rh + 44))
    for i, (num, t, sub, extra) in enumerate(rules):
        ry = ry0 + 12 + i * rh
        mid = ry + rh / 2
        if i:
            d.append(sep(X0, X0 + CW, ry))
        if num is None:
            d.append(icon('lock', X0 + 12, mid - 8, 16, C['faint'], 1.6))
            n_label = '1'
        else:
            d.append(handle(X0 + 15, mid - 6))
            n_label = str(num)
        d.append(f'<circle cx="{X0 + 50}" cy="{mid}" r="11" fill="{C["btn"]}"/>')
        d.append(T(X0 + 50, mid + 4.5, n_label, 12.5, 800, C['fg'], anchor='middle'))
        d.append(T(X0 + 72, mid - 3, t, 15))
        d.append(T(X0 + 72, mid + 15, sub, 12.5, 400, C['dim']))
        if extra == 'always':
            tg, _ = tag(X0 + CW - 16, mid - 13, 'Always on', None, C['btn'], C['dim'], anchor_right=True)
            d.append(tg)
        else:
            d.append(icon('close', X0 + CW - 32, mid - 7, 14, C['dim'], 1.8))
            if extra:
                w = tw(extra, 13, 600) + 36
                bx = X0 + CW - 50 - w
                d.append(R(bx, mid - 14, w, 28, 7, fill=C['btn']))
                d.append(T(bx + 10, mid + 4.5, extra, 13, 600))
                d.append(icon('chev_down', bx + w - 20, mid - 5, 11, C['fg'], 2))
    ay = ry0 + 12 + len(rules) * rh
    d.append(sep(X0, X0 + CW, ay))
    d.append(icon('plus', X0 + 16, ay + 15, 14, C['accent_fg'], 2))
    d.append(T(X0 + 40, ay + 27, 'Add Rule', 14.5, 700, C['accent_fg']))
    d.append(T(X0 + CW - 16, ay + 27, add_hint, 12.5, 400, C['faint'], anchor='end'))
    # manual choices switch
    my = ay + 44 + 10
    d.append(card(X0, my, CW, 52))
    d.append(T(X0 + 16, my + 23, 'Don’t change groups I edited by hand', 15))
    d.append(T(X0 + 16, my + 41, '3 groups have manual choices', 12.5, 400, C['dim']))
    d.append(R(X0 + CW - 64, my + 14, 48, 26, 13, fill=C['accent']) + f'<circle cx="{X0 + CW - 29}" cy="{my + 27}" r="10" fill="#ffffff"/>')
    # footer
    fy2 = DY + DH - 64
    d.append(f'<path d="M{DX} {fy2}H{DX + DW}V{DY + DH - 18}Q{DX + DW} {DY + DH} {DX + DW - 18} {DY + DH}H{DX + 18}Q{DX} {DY + DH} {DX} {DY + DH - 18}Z" fill="{C["dialog"]}"/>')
    d.append(L(DX, fy2 + .5, DX + DW, fy2 + .5, C['line']))
    d.append(f'<text x="{X0}" y="{fy2 + 28}" font-family="{FONT}" fill="{C["fg"]}" font-size="15"><tspan font-weight="700">{esc(sel_text)}</tspan>'
             f'<tspan fill="{C["success"]}" font-weight="700" dx="5">· {esc(free_text)}</tspan></text>')
    d.append(icon('info', X0, fy2 + 36, 14, C['warning'], 1.7))
    d.append(T(X0 + 20, fy2 + 48, warn, 12.5, 600, C['warning']))
    d.append(pill(X0 + CW - 196, fy2 + 14, 92, 36, 'Cancel', 'neutral'))
    d.append(pill(X0 + CW - 92, fy2 + 14, 92, 36, 'Apply', 'suggested'))
    b.append(G('smart-select-dialog', *d))
    save(fname, 'Winnow — Smart Select (' + mode + ')', desc, '\n'.join(b))


def smart_select_images():
    smart_select(
        '7-smart-select-images.svg', 'Similar Images mode', ['Photos', 'Screenshots', 'Backups', 'Custom'],
        [(None, 'Is in a Keep folder', 'Always applied first', 'always'),
         (2, 'Has the best quality', 'Resolution, then file size, then format', 'Resolution'),
         (3, 'Still has its photo info', 'Camera, date taken and location (EXIF)', None),
         (4, 'Has the cleanest name', 'Avoids “(1)”, “- Copy”, “Copy of”, “_2”', None),
         (5, 'Is the oldest', 'By date taken, then date created', 'Oldest')],
        'Format · Sharpness · Drive · Original vs edited…',
        'Selects 228 photos', 'frees 1.1 GB', '2 groups need review — the rules tie there',
        'Screen 7: Smart Select in Similar Images mode, over the similar-photos page',
        lambda: similar_body(show_bar=False))


def smart_select_files():
    smart_select(
        '8-smart-select-files.svg', 'Identical Files mode', ['General', 'Downloads', 'Backups', 'Media Library'],
        [(None, 'Is in a Keep folder', 'Always applied first', 'always'),
         (2, 'Isn’t in a temporary place', 'Downloads, Desktop, temp folders and Trash lose', None),
         (3, 'Has the cleanest name', 'Avoids “(1)”, “- Copy”, “Copy of”, “_2”', None),
         (4, 'Is on the internal drive', 'Laptop copy wins over USB or network drives', 'Internal'),
         (5, 'Is the most organised', 'Deeper, deliberately filed folders win', 'Deepest path'),
         (6, 'Is the oldest', 'By date created, then date modified', 'Oldest')],
        'Inside a project · Library folder · Shortest name…',
        'Selects 1,192 files', 'frees 4.7 GB', '3 groups need review — the rules tie there',
        'Screen 8: Smart Select in Identical Files mode, over the identical-files page',
        lambda: results_body(show_bar=False))

# =====================================================================
# 9. Working while a scan runs in the background
# =====================================================================
def live_sidebar():
    s = [R(0, 0, SW, H, fill=C['sidebar'])]
    s.append(header(0, SW, 'Results', 'Scan in progress', left=[('icon', 'back')], right=[],
                    bg=C['sidebar'], line=False, ident='sidebar-header'))
    s.append(card(12, 59, 336, 92))
    s.append(f'<text x="28" y="100" font-family="{FONT}"><tspan font-size="28" font-weight="800" fill="{C["fg"]}">2.9 GB</tspan>'
             f'<tspan font-size="15" fill="{C["fg"]}" dx="8">found so far</tspan></text>')
    s.append(T(28, 128, '741 duplicates in 241 groups · still growing', 13, 400, C['dim']))
    s.append(R(12, 163, 336, 36, 8, fill=C['entry']))
    s.append(icon('search', 24, 173, 16, C['dim']))
    s.append(T(50, 186, 'Search files', 14.5, 400, C['faint']))
    s.append(icon('sort', 18, 212, 14, C['dim'], 1.6))
    s.append(T(38, 224, 'Largest savings first', 12.5, 600, C['dim']))
    s.append(icon('chev_down', 38 + tw('Largest savings first', 12.5, 600) + 4, 214, 11, C['dim'], 2))
    # Pill sits in the gap under the sort control, not on top of a filename.
    lab = 'Show 12 new groups'
    pw = tw(lab, 13, 600) + 48
    s.append(G('new-results-pill',
               R(SW / 2 - pw / 2, 242, pw, 32, 16, fill=C['accent'], extra=' filter="url(#float-shadow)"'),
               icon('arrow_up', SW / 2 - pw / 2 + 14, 250, 16, '#ffffff', 2),
               T(SW / 2 - pw / 2 + 36, 263, lab, 13, 700, '#ffffff')))
    # flag: None, 'new' (already in the list), or 'scanning' (cannot be trashed)
    rows = [('ubuntu-24.04-desktop.iso', 'iso', '2 copies · 5.7 GB each', '5.7 GB', 0, None),
            ('Wedding_Highlights.mp4', 'video', '2 copies · 1.4 GB each', '1.4 GB', 0, None),
            ('Project_Backup_Final.zip', 'zip', '3 copies · 380 MB each', '760 MB', 0, 'new'),
            ('Lecture_Week3.mkv', 'video', '2 copies', '512 MB', 0, 'scanning'),
            ('IMG_2041.jpg', 'photo:sunset', '3 copies · 16 MB each', '32 MB', 2, None),
            ('Thesis_Draft.pdf', 'pdf', '4 copies · 8.1 MB each', '24.3 MB', 0, 'new')]
    y = 284
    list_top = y
    for i, (name, kind, sub, size, nsel, flag) in enumerate(rows):
        if i == 4:
            s.append(R(6, y + 2, SW - 12, 56, 8, fill=C['select']))
        s.append(thumb(kind, 16, y + 10, 40, f'lv{i}'))
        if flag == 'new':
            s.append(f'<circle cx="56" cy="{y + 12}" r="5" fill="{C["accent"]}" stroke="{C["sidebar"]}" stroke-width="2"/>')
        s.append(T(68, y + 27, name, 14.5, 600 if i == 4 else 400))
        s.append(T(68, y + 46, sub, 12.5, 400, C['dim']))
        s.append(T(SW - 16, y + 27, size, 13.5, 700, anchor='end'))
        if flag == 'scanning':
            label = 'Still scanning'
            s.append(icon('warning', SW - 16 - tw(label, 12, 600) - 18, y + 34, 13, C['warning'], 1.6))
            s.append(T(SW - 16, y + 46, label, 12, 600, C['warning'], anchor='end'))
        elif nsel:
            s.append(T(SW - 16, y + 46, f'{nsel} selected', 12, 600, C['accent_fg'], anchor='end'))
        y += 60
    # skeleton row = results still arriving, fully above the progress panel
    sk = [R(16, y + 10, 40, 40, 7, fill=C['skeleton']), R(68, y + 16, 170, 10, 5, fill=C['skeleton']),
          R(68, y + 36, 110, 8, 4, fill=C['skeleton2']), R(SW - 66, y + 16, 50, 10, 5, fill=C['skeleton'])]
    s.append(G('skeleton-row', *sk))
    s.append(R(SW - 8, list_top, 3, (y + 52) - list_top, 1.5, fill=C['track']))
    s.append(R(SW - 8, list_top + 8, 3, 72, 1.5, fill=C['dim']))
    # compact live progress panel
    py = H - 12 - 168
    pp = [card(12, py, 336, 168)]
    pp.append(f'<circle cx="34" cy="{py + 24}" r="7.5" fill="none" stroke="{C["accent_tint"]}" stroke-width="2.6"/>')
    pp.append(f'<circle cx="34" cy="{py + 24}" r="7.5" fill="none" stroke="{C["accent"]}" stroke-width="2.6" stroke-linecap="round" '
              f'stroke-dasharray="14 48" transform="rotate(-90 34 {py + 24})"/>')
    pp.append(f'<text x="52" y="{py + 29}" font-family="{FONT}" fill="{C["fg"]}" font-size="14"><tspan font-weight="700">Scanning</tspan>'
              f'<tspan fill="{C["dim"]}" dx="4">· Checking contents</tspan></text>')
    pp.append(R(272, py + 10, 28, 28, 14, fill=C['btn']) + icon('pause', 278, py + 16, 16, C['fg'], 1.9))
    pp.append(R(306, py + 10, 28, 28, 14, fill=C['btn']) + icon('stop', 312, py + 16, 16, C['fg'], 1.7))
    pp.append(R(26, py + 48, 308, 6, 3, fill=C['track2']) + R(26, py + 48, 308 * .61, 6, 3, fill=C['accent']))
    pp.append(T(26, py + 74, '61% · about 2 min left', 12.5, 600, C['fg']))
    pp.append(T(334, py + 74, '5,730 / 9,412 files', 12.5, 400, C['dim'], anchor='end'))
    pp.append(sep(12, 348, py + 88))
    pp.append(photo(26, py + 98, 36, 36, 6, 'beach', 'livefile'))
    pp.append(T(72, py + 113, 'IMG_20231114_181202.jpg', 13, 600))
    pp.append(T(72, py + 130, '~/Pictures/2023/Goa', 11.5, 400, C['dim'], family=MONO))
    for i, col in enumerate([C['success_bg'], C['success_bg'], C['accent'], C['todo_seg']]):
        pp.append(R(26 + i * 30, py + 150, 24, 5, 2.5, fill=col))
    pp.append(T(152, py + 156, 'Step 3 of 4', 12, 400, C['dim']))
    pp.append(T(318, py + 156, 'Details', 12.5, 700, C['accent_fg'], anchor='end'))
    pp.append(icon('chev_up', 320, py + 146, 12, C['accent_fg'], 2))
    s.append(G('live-progress-panel', *pp))
    s.append(L(SW - .5, 0, SW - .5, H, C['divider']))
    return G('sidebar', *s)


def background_scan():
    b = results_body(sb=live_sidebar(), subtitle='Group 5 · ready to review',
                     bar=('2 files selected', '32 MB will be freed'), scanning_note=True)
    save('9-scan-in-background.svg', 'Winnow — Reviewing While Scanning',
         'Screen 9: Finished groups can be reviewed while the scan runs. Still-growing groups are marked and left alone. The new-groups pill does not cover a row.',
         '\n'.join(b))


# =====================================================================
# 10. Preferences  /  11. Scan problems
# =====================================================================
def switch(x, y, on):
    if on:
        return R(x, y, 48, 26, 13, fill=C['accent']) + f'<circle cx="{x + 35}" cy="{y + 13}" r="10" fill="#ffffff"/>'
    return R(x, y, 48, 26, 13, fill=C['switch_off']) + f'<circle cx="{x + 13}" cy="{y + 13}" r="10" fill="#ffffff"/>'


def dialog_frame(DX, DY, DW, DH, title):
    return [R(DX, DY, DW, DH, 18, fill=C['dialog_bg'], extra=' filter="url(#float-shadow)"'),
            f'<path d="M{DX} {DY + 47}V{DY + 18}Q{DX} {DY} {DX + 18} {DY}H{DX + DW - 18}Q{DX + DW} {DY} {DX + DW} {DY + 18}V{DY + 47}Z" fill="{C["dialog"]}"/>',
            L(DX, DY + 47.5, DX + DW, DY + 47.5, C['line']),
            T(DX + DW / 2, DY + 29, title, 15, 700, anchor='middle'),
            close_btn(DX + DW - 25, DY + 23)]


def pref_group(X0, CW, y, title, rows, d):
    """rows: (title, subtitle, kind, value). Returns y after the group."""
    d.append(T(X0, y, title, 15, 700))
    h = sum(56 if r[1] else 48 for r in rows)
    d.append(card(X0, y + 12, CW, h))
    ry = y + 12
    for i, (t, sub, kind, val) in enumerate(rows):
        rh = 56 if sub else 48
        if i:
            d.append(sep(X0, X0 + CW, ry))
        mid = ry + rh / 2
        if sub:
            d.append(T(X0 + 16, mid - 3, t, 15))
            d.append(T(X0 + 16, mid + 15, sub[0], 12.5, 600 if sub[1] else 400, sub[1] or C['dim']))
        else:
            d.append(T(X0 + 16, mid + 5, t, 15))
        if kind == 'switch':
            d.append(switch(X0 + CW - 64, mid - 13, val))
        elif kind == 'combo':
            d.append(T(X0 + CW - 40, mid + 5, val, 14.5, 400, C['dim'], anchor='end'))
            d.append(icon('chev_down', X0 + CW - 32, mid - 6, 12, C['dim'], 2))
        elif kind == 'spin':
            bx = X0 + CW - 150
            d.append(R(bx, mid - 16, 134, 32, 8, fill=C['btn']))
            d.append(T(bx + 16, mid + 6, '−', 17, 600, C['fg'], anchor='middle'))
            d.append(T(bx + 67, mid + 5, val, 14.5, 600, anchor='middle'))
            d.append(T(bx + 118, mid + 6, '+', 17, 600, C['fg'], anchor='middle'))
        elif kind == 'button':
            w = tw(val, 13.5, 600) + 28
            d.append(pill(X0 + CW - 16 - w, mid - 15, w, 30, val, 'neutral', None, 13.5, 7))
        elif kind == 'tag':
            tg, _ = tag(X0 + CW - 26, mid - 13, val, 'check', C['success_tint'], C['success'], anchor_right=True)
            d.append(tg)
        ry += rh
    return ry


def preferences():
    b = welcome_body()
    b.append(R(0, 0, W, H, fill='#000000', opacity=.32))
    DX, DY, DW, DH = 300, 140, 600, 640
    X0, CW = DX + 28, DW - 56
    d = dialog_frame(DX, DY, DW, DH, 'Preferences')
    y = DY + 76
    y = pref_group(X0, CW, y, 'Scanning', [
        ('Default mode', None, 'combo', 'Identical Files'),
        ('Minimum file size', ('Smaller files are ignored', None), 'spin', '1 KB'),
        ('Include hidden files', ('Names starting with a dot', None), 'switch', False),
        ('Cross into other drives', ('Follow mounted drives inside scanned folders', None), 'switch', False)], d)
    y = pref_group(X0, CW, y + 28, 'Performance', [
        ('Disk reading', ('SSD detected — reading files in parallel', None), 'combo', 'Automatic'),
        ('Accurate image matching', ('Slower, but better with edited photos (pHash)', None), 'switch', False),
        ('Saved fingerprints', ('214 MB · 182,440 files — makes rescans fast', None), 'button', 'Clear')], d)
    d.append(icon('info', X0, y + 18, 14, C['dim'], 1.6))
    d.append(T(X0 + 22, y + 30, 'Defaults for a new scan. Advanced Options can change them for one scan.', 12.5, 400, C['dim']))
    b.append(G('preferences-dialog', *d))
    save('10-preferences.svg', 'Winnow — Preferences',
         'Screen 10: Preferences. Defaults for a new scan. Local AI is omitted until that feature exists.',
         '\n'.join(b))


def scan_problems():
    b = scanning_body()
    b.append(R(0, 0, W, H, fill='#000000', opacity=.32))
    DX, DY, DW, DH = 320, 130, 560, 640
    X0, CW = DX + 24, DW - 48
    d = dialog_frame(DX, DY, DW, DH, 'Left Out')
    y = DY + 82
    d.append(T(X0, y, 'Couldn’t Be Read', 15, 700))
    d.append(T(X0 + CW, y, 'These files were left out of the results', 12.5, 400, C['dim'], anchor='end'))
    d.append(card(X0, y + 12, CW, 3 * 60))
    probs = [('/media/usb/PhoneBackup/DCIM/.thumbnails/', 'cache.db', 'Permission denied'),
             ('~/Downloads/', 'movie_part3.mkv', 'File changed while it was being read'),
             ('~/Pictures/WhatsApp/', 'IMG-20240511-WA0007.jpg', 'Damaged image — couldn’t decode')]
    for i, (dr, n, why) in enumerate(probs):
        ry = y + 12 + i * 60
        if i:
            d.append(sep(X0, X0 + CW, ry))
        d.append(icon('warning', X0 + 16, ry + 15, 18, C['warning'], 1.6))
        d.append(f'<text x="{X0 + 48}" y="{ry + 26}" font-family="{FONT}" font-size="13.5"><tspan fill="{C["dim"]}">{esc(dr)}</tspan>'
                 f'<tspan font-weight="700" fill="{C["fg"]}">{esc(n)}</tspan></text>')
        d.append(T(X0 + 48, ry + 45, why, 12.5, 400, C['dim']))
        if i == 1:
            d.append(T(X0 + CW - 18, ry + 32, 'Retry', 14, 700, C['accent_fg'], anchor='end'))
        else:
            d.append(icon('external', X0 + CW - 34, ry + 22, 16, C['dim'], 1.6))
    y2 = y + 12 + 180 + 36
    d.append(T(X0, y2, 'Skipped on Purpose', 15, 700))
    d.append(card(X0, y2 + 12, CW, 3 * 48))
    skips = [('14 folders matched your exclude patterns', 'View'),
             ('2 symbolic links were not followed', 'View'),
             ('1,804 files were smaller than 1 KB', 'View')]
    for i, (t, a) in enumerate(skips):
        ry = y2 + 12 + i * 48
        if i:
            d.append(sep(X0, X0 + CW, ry))
        d.append(icon('info', X0 + 16, ry + 16, 16, C['dim'], 1.6))
        d.append(T(X0 + 48, ry + 29, t, 14.5))
        if a:
            d.append(T(X0 + CW - 18, ry + 29, a, 14, 700, C['accent_fg'], anchor='end'))
    by = DY + DH - 64
    d.append(pill(X0 + CW - 168, by + 14, 168, 36, 'Copy Report', 'suggested', 'copy', 14))
    b.append(G('scan-problems-dialog', *d))
    save('11-scan-problems.svg', 'Winnow — Left Out',
         'Screen 11: Files that could not be read, and what was skipped on purpose. Retry is only offered for the file that changed. Copy Report is the action.',
         '\n'.join(b))


if __name__ == '__main__':
    welcome(); setup(); scanning(); results(); similar(); compare(); confirm(); smart_select_images(); smart_select_files(); background_scan(); preferences(); scan_problems()
    print('\n'.join(sorted(os.listdir(OUT))))
