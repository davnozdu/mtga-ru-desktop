#!/usr/bin/env python3
"""Рисует подсказки кнопок и встраивает их в decky-plugin/mtga_focus_overlay.py (нужен Pillow, только для разработки).

    python3 scripts/gen_hints.py [шрифт.ttf]

Картинки готовятся заранее, поэтому на приставке не нужны ни шрифты, ни сторонние библиотеки.
"""
import base64, re, struct, sys, zlib
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

FONT = sys.argv[1] if len(sys.argv) > 1 else "/System/Library/Fonts/Supplemental/Arial Bold.ttf"
GREEN, BLUE, YELLOW = (96, 190, 80), (70, 140, 230), (226, 178, 40)
RED = (214, 70, 60)
A, B, X, Y = ("A", GREEN), ("B", RED), ("X", BLUE), ("Y", YELLOW)
# Номер = `Hint` в crates/mtga-ru-agent/src/smart_nav.rs
HINTS = {
    1: [A, "разыграть", X, "рассмотреть"],
    2: [X, "рассмотреть"],
    3: [A, "выбрать", X, "рассмотреть"],
    4: [A, "снять выбор", X, "рассмотреть"],
    5: [A, "или", Y, "нажать"],
    6: [A, "нажать"],
    7: [A, "применить", X, "рассмотреть"],
    8: [B, "закрыть"],
}
SS, H, R = 4, 40, 13  # сглаживание, высота плашки, радиус кружка


def render(parts):
    font = ImageFont.truetype(FONT, 19 * SS)
    small = ImageFont.truetype(FONT, 17 * SS)
    pos, x = [], 14
    for i, p in enumerate(parts):
        w = 2 * R if isinstance(p, tuple) else font.getlength(p) / SS
        pos.append(x)
        nxt = parts[i + 1] if i + 1 < len(parts) else None
        x += w + (18 if not isinstance(p, tuple) and p != "или" and isinstance(nxt, tuple) else 8)
    W = int(x - 8 + 16)
    im = Image.new("RGBA", (W * SS, H * SS), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((0, 0, W * SS - 1, H * SS - 1), 12 * SS, fill=(16, 18, 24, 225))
    for p, px in zip(parts, pos):
        cy = H * SS / 2
        if isinstance(p, tuple):
            cx = (px + R) * SS
            d.ellipse((cx - R * SS, cy - R * SS, cx + R * SS, cy + R * SS), fill=p[1] + (255,))
            d.text((cx, cy), p[0], font=small, fill=(255, 255, 255, 255), anchor="mm")
        else:
            d.text((px * SS, cy), p, font=font, fill=(240, 240, 240, 255), anchor="lm")
    return im.resize((W, H), Image.LANCZOS)


def main():
    raw, sheet = b"", Image.new("RGB", (420, 48 * len(HINTS)), (70, 90, 70))
    for n, (k, parts) in enumerate(HINTS.items()):
        im = render(parts)
        sheet.paste(im, (4, 48 * n + 4), im)
        px = im.tobytes()
        out = bytearray()
        for i in range(0, len(px), 4):  # премультиплицированный BGRA, как ждёт gamescope
            r, g, b, a = px[i:i + 4]
            out += bytes((b * a // 255, g * a // 255, r * a // 255, a))
        raw += struct.pack("<HHH", k, *im.size) + bytes(out)
    data = base64.b64encode(zlib.compress(raw, 9)).decode()
    body = "\n".join(f'    "{data[i:i + 116]}"' for i in range(0, len(data), 116))
    p = Path(__file__).resolve().parent.parent / "decky-plugin" / "mtga_focus_overlay.py"
    s = p.read_text(encoding="utf-8")
    s, n = re.subn(r"(# --- HINTS:BEGIN[^\n]*\n).*?(# --- HINTS:END)", lambda m: f"{m[1]}HINTS_Z = (\n{body}\n)\n{m[2]}", s, flags=re.S)
    assert n == 1, "нет меток HINTS в оверлее"
    p.write_text(s, encoding="utf-8")
    if len(sys.argv) > 2:
        sheet.save(sys.argv[2])
    print("подсказок:", len(HINTS), "байт в файле:", len(data))


main()
