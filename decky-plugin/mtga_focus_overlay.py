#!/usr/bin/env python3
"""Золотая рамка фокуса геймпада поверх MTG Arena (SteamOS / CachyOS / Bazzite / gamescope).

Нативная реализация через `ctypes` + `libX11.so.6` / `libXfixes.so.3` — **без внешних Python-пакетов**
(`python-xlib` не нужен, работает из коробки на CachyOS, Arch, Bazzite и SteamOS!).

Окно X11 с атомом `GAMESCOPE_EXTERNAL_OVERLAY` (как MangoHud): gamescope выводит его поверх игры,
весь ввод проходит насквозь (`ShapeInput` = пустой регион). Внутрь Unity ничего не встраивается.

Агент игры пишет прямоугольник выбранной цели в `<MTGA>/mtga_ru/focus.bin`:
    `<IIffffI`  seq, visible, x, y, w, h, hint — доли окна (0..1), начало — левый верхний угол;
    hint — номер подсказки кнопок (0 — нет; старый агент пишет 24 байта без неё).

Скорость и батарея ROG Ally (120 Гц):
- Перелёт к новой цели (`85 мс`) — 120 к/с; мягкая пульсация `1.5 с` — 30 к/с; далее полный покой
  (0 перерисовок, 0% CPU/GPU) до автоскрытия через `5.0 с`.
- Стирается и перерисовывается только узкая область вокруг уголков, а не весь экран.
"""

import base64
import ctypes
from ctypes import byref, c_char_p, c_int, c_long, c_uint, c_ulong, c_void_p, POINTER, Structure
import glob
import math
import os
import struct
import sys
import time
import zlib

THICK = 4          # толщина уголков
GLOW = 6           # ширина свечения снаружи
PAD = 4            # отступ уголков от объекта
CORNER = 0.22      # длина уголка — доля меньшей стороны
PULSE_SEC = 1.5    # сколько пульсировать после перехода (дальше статика без нагрузки на батарею)
HIDE_SEC = 5.0     # через сколько секунд без нажатий рамка гаснет
FADE_SEC = 0.30    # время угасания
FLY_SEC = 0.085    # время перелёта к новой цели

# Подсказки кнопок: готовые картинки, создаются scripts/gen_hints.py
# --- HINTS:BEGIN (не править вручную)
HINTS_Z = (
    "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"
    "uScYrYJMhM+0qZP1eE/yO9jd5ZXLhSkgN+A+iA+qGBaqdOfHIxbxmpCjcD/8zp3IwoR+czE+R48cNjLaRdu/b182pha8jLnAGuIi8CpkNNwbY497M54B"
    "LmPNwDnIXeVDg5VkXGPF/MTm94XgcjmCy/uH2sVlyL8xJ4dxUy7P4XLNvO6yksjNbY70Ilg9lLuf+sCK1bjOobwMXL40jqvepppdXKZ2LcKrwCY2h7BP"
    "YQxhR2V2L8w1wz7gMuYNcgPoBLa8QwcPZANXiI5O+QC4DFquXa2Kih27fetW3lgiX0OWgIx36eJFOtenT52kuAxcwz2BHd99+w3Ftj//+MNUrWJ5RXCZ"
    "UgrwCnwlw8laAAyCLPTu7Jn69q1barp3idJ26dxR27ZF83jI7Y7wR4zLjJdhO5z3Pmxvi9LIu2Snp6dx8UQ3hM0BPANdjuEy9L2+vXolRnfqoIXNPIrw"
    "BeQcyDtY8/F8YlyGvIw8l1d/u5JLBCru+rVrecxmhHcFX/+49YcsjANk6RqVKyohW6Wk8HarpYsWpuEavDvTJ3/99QIdt8uXL+d6ETrGMwCXcWz61Cl6"
    "0H2l8FAlcGQI0cv5NSyXG/XG8GSPkk8eh8dwGXnh7i0uApeJLAxbReI3Y6kNg7PwuJynU3CaNb3J7zo7tGMwXE5Z242LaVA0LkM3w1gRWdUE2wK1qZG/"
    "oClm1/j1woUc4BloHRgBGun/eu9EyHWgXY1GY8kh43SFjKkv5Ycm8USWLJIfgEOgH4oxhDYwf5hf8hyEHnysPthAPx8qU6z8ZDnFo4u//poDeRSY+irB"
    "T9wT8j346tTJkzmgbzw7fov1lMk2zujh0sVfczAueDfQY7tWLaw8Pefd2USmcpXjd3g++D2w7uDcjz9sycJ78PFA3vJ6tWupoNvh3GerVqaDhrG+Qb6H"
    "zb4DkSVgt8Hf7wmfgr4gt4Pm4GOCLI6+bly/RoEL8wN9GM8FvVaMy9AzBhI+i+rYXkP5ifAV1jOsjU+r3z0xLocHKGP2DLGLy7AZdz42gNsu28f7+yx5"
    "3D2Cxbd0d6n8nJidzJktZtpm/PYhlavt+f+Ay31/HctVa1XVIS7Dx0vGRZuWToeKg1wMGmJxV3SMyLjieuAOcBlyH+jWYiloUoNchnUWuOwn2D+BFUmJ"
    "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"
)
# --- HINTS:END

# X11 constants
InputOutput = 1
TrueColor = 4
AllocNone = 0
PropModeReplace = 0
CWBackPixel = 1 << 1
CWBorderPixel = 1 << 3
CWOverrideRedirect = 1 << 9
CWColormap = 1 << 13
ShapeInput = 2


class XVisualInfo(Structure):
    _fields_ = [
        ("visual", c_void_p),
        ("visualid", c_ulong),
        ("screen", c_int),
        ("depth", c_int),
        ("c_class", c_int),
        ("red_mask", c_ulong),
        ("green_mask", c_ulong),
        ("blue_mask", c_ulong),
        ("colormap_size", c_int),
        ("bits_per_rgb", c_int),
    ]


class XSetWindowAttributes(Structure):
    _fields_ = [
        ("background_pixmap", c_ulong),
        ("background_pixel", c_ulong),
        ("border_pixmap", c_ulong),
        ("border_pixel", c_ulong),
        ("bit_gravity", c_int),
        ("win_gravity", c_int),
        ("backing_store", c_int),
        ("backing_planes", c_ulong),
        ("backing_pixel", c_ulong),
        ("save_under", c_int),
        ("event_mask", c_long),
        ("do_not_propagate_mask", c_long),
        ("override_redirect", c_int),
        ("colormap", c_ulong),
        ("cursor", c_ulong),
    ]


class XEvent(Structure):
    _fields_ = [("pad", c_long * 24)]


def argb(a: float, r: float, g: float, b: float) -> int:
    """Премультиплицированный ARGB для композитора gamescope."""
    a = max(0.0, min(1.0, a))
    return (int(a * 255) << 24) | (int(r * a) << 16) | (int(g * a) << 8) | int(b * a)


def game_running() -> bool:
    try:
        for pid in os.listdir("/proc"):
            if pid.isdigit():
                try:
                    with open(f"/proc/{pid}/cmdline", "rb") as f:
                        if b"MTGA.exe" in f.read(512):
                            return True
                except OSError:
                    pass
    except OSError:
        pass
    return False


def _prepare_x11_auth() -> None:
    if os.environ.get("XAUTHORITY") and os.path.isfile(os.environ["XAUTHORITY"]):
        return
    # На CachyOS / SteamOS Decky работает от root, а Xwayland запущен от пользователя (обычно uid 1000)
    cands = sorted(glob.glob("/run/user/*/xauth_*")) + sorted(glob.glob("/run/user/*/.mutter-Xwaylandauth.*"))
    cands += sorted(glob.glob("/home/*/.Xauthority")) + sorted(glob.glob("/tmp/xauth_*"))
    for p in cands:
        if os.path.isfile(p):
            os.environ["XAUTHORITY"] = p
            break


class Overlay:
    def __init__(self) -> None:
        _prepare_x11_auth()
        x11 = ctypes.CDLL("libX11.so.6")
        x11.XOpenDisplay.argtypes = [c_char_p]
        x11.XOpenDisplay.restype = c_void_p
        x11.XDefaultScreen.argtypes = [c_void_p]
        x11.XDefaultScreen.restype = c_int
        x11.XRootWindow.argtypes = [c_void_p, c_int]
        x11.XRootWindow.restype = c_ulong
        x11.XDisplayWidth.argtypes = [c_void_p, c_int]
        x11.XDisplayWidth.restype = c_int
        x11.XDisplayHeight.argtypes = [c_void_p, c_int]
        x11.XDisplayHeight.restype = c_int
        x11.XMatchVisualInfo.argtypes = [c_void_p, c_int, c_int, c_int, POINTER(XVisualInfo)]
        x11.XMatchVisualInfo.restype = c_int
        x11.XCreateColormap.argtypes = [c_void_p, c_ulong, c_void_p, c_int]
        x11.XCreateColormap.restype = c_ulong
        x11.XCreateWindow.argtypes = [
            c_void_p, c_ulong, c_int, c_int, c_uint, c_uint, c_uint,
            c_int, c_uint, c_void_p, c_ulong, POINTER(XSetWindowAttributes),
        ]
        x11.XCreateWindow.restype = c_ulong
        x11.XStoreName.argtypes = [c_void_p, c_ulong, c_char_p]
        x11.XInternAtom.argtypes = [c_void_p, c_char_p, c_int]
        x11.XInternAtom.restype = c_ulong
        x11.XChangeProperty.argtypes = [c_void_p, c_ulong, c_ulong, c_ulong, c_int, c_int, c_void_p, c_int]
        x11.XCreateGC.argtypes = [c_void_p, c_ulong, c_ulong, c_void_p]
        x11.XCreateGC.restype = c_void_p
        x11.XSetForeground.argtypes = [c_void_p, c_void_p, c_ulong]
        x11.XFillRectangle.argtypes = [c_void_p, c_ulong, c_void_p, c_int, c_int, c_uint, c_uint]
        x11.XMapWindow.argtypes = [c_void_p, c_ulong]
        x11.XUnmapWindow.argtypes = [c_void_p, c_ulong]
        x11.XCreatePixmap.argtypes = [c_void_p, c_ulong, c_uint, c_uint, c_uint]
        x11.XCreatePixmap.restype = c_ulong
        x11.XCreateImage.argtypes = [c_void_p, c_void_p, c_uint, c_int, c_int, c_void_p, c_uint, c_uint, c_int, c_int]
        x11.XCreateImage.restype = c_void_p
        x11.XPutImage.argtypes = [
            c_void_p, c_ulong, c_void_p, c_void_p, c_int, c_int, c_int, c_int, c_uint, c_uint
        ]
        x11.XCopyArea.argtypes = [
            c_void_p, c_ulong, c_ulong, c_void_p, c_int, c_int, c_uint, c_uint, c_int, c_int
        ]
        x11.XFlush.argtypes = [c_void_p]
        x11.XSync.argtypes = [c_void_p, c_int]
        x11.XPending.argtypes = [c_void_p]
        x11.XPending.restype = c_int
        x11.XNextEvent.argtypes = [c_void_p, POINTER(XEvent)]

        self.x11 = x11
        self.dpy = None
        want = os.environ.get("MTGA_OVERLAY_DISPLAY")
        displays = [want] if want else [os.environ.get("DISPLAY", ":0"), ":0", ":1"]
        seen = set()
        for d in displays:
            if not d or d in seen:
                continue
            seen.add(d)
            dpy = x11.XOpenDisplay(d.encode("utf-8"))
            if dpy:
                self.dpy = dpy
                break
        if not self.dpy:
            raise SystemExit("не удалось открыть X11 DISPLAY (:0 / :1)")

        scr = x11.XDefaultScreen(self.dpy)
        root = x11.XRootWindow(self.dpy, scr)
        self.W = x11.XDisplayWidth(self.dpy, scr)
        self.H = x11.XDisplayHeight(self.dpy, scr)

        vinfo = XVisualInfo()
        if not x11.XMatchVisualInfo(self.dpy, scr, 32, TrueColor, byref(vinfo)):
            raise SystemExit("нет 32-битного TrueColor visual")

        cmap = x11.XCreateColormap(self.dpy, root, vinfo.visual, AllocNone)
        swa = XSetWindowAttributes()
        swa.background_pixel = 0
        swa.border_pixel = 0
        swa.override_redirect = 1
        swa.colormap = cmap
        mask = CWBackPixel | CWBorderPixel | CWOverrideRedirect | CWColormap

        self.win = x11.XCreateWindow(
            self.dpy, root, 0, 0, self.W, self.H, 0, 32, InputOutput, vinfo.visual, mask, byref(swa)
        )
        x11.XStoreName(self.dpy, self.win, b"mtga-ru-focus")

        atom_ov = x11.XInternAtom(self.dpy, b"GAMESCOPE_EXTERNAL_OVERLAY", 0)
        atom_card = x11.XInternAtom(self.dpy, b"CARDINAL", 0)
        one = c_ulong(1)
        x11.XChangeProperty(self.dpy, self.win, atom_ov, atom_card, 32, PropModeReplace, byref(one), 1)

        # Пустой ShapeInput регион — клики и касания проходят сквозь оверлей прямо в игру
        self._make_click_through()

        self.gc = x11.XCreateGC(self.dpy, self.win, 0, None)
        self.mapped = False
        self.used = False  # окно хоть раз показывалось
        self.drawn = None
        self.hint_rect = None
        self._ev = XEvent()
        self.hints = {}
        try:
            self._load_hints(vinfo.visual)
        except Exception:  # noqa: BLE001 — без подсказок рамка всё равно должна работать
            self.hints = {}

    def _load_hints(self, visual) -> None:
        """Загружает картинки подсказок в X-сервер один раз: дальше это дешёвое копирование области."""
        raw = zlib.decompress(base64.b64decode(HINTS_Z)) if HINTS_Z else b""
        pos = 0
        while pos + 6 <= len(raw):
            k, w, h = struct.unpack_from("<HHH", raw, pos)
            pos += 6
            buf = ctypes.create_string_buffer(raw[pos:pos + w * h * 4], w * h * 4)
            pos += w * h * 4
            img = self.x11.XCreateImage(self.dpy, visual, 32, 2, 0, ctypes.addressof(buf), w, h, 32, 0)
            if not img:
                continue
            pix = self.x11.XCreatePixmap(self.dpy, self.win, w, h, 32)
            self.x11.XPutImage(self.dpy, pix, self.gc, img, 0, 0, 0, 0, w, h)
            self.x11.XFlush(self.dpy)
            self.hints[k] = (pix, w, h, buf, img)

    def _make_click_through(self) -> None:
        try:
            xfixes = ctypes.CDLL("libXfixes.so.3")
            xfixes.XFixesCreateRegion.argtypes = [c_void_p, c_void_p, c_int]
            xfixes.XFixesCreateRegion.restype = c_ulong
            xfixes.XFixesSetWindowShapeRegion.argtypes = [c_void_p, c_ulong, c_int, c_int, c_int, c_ulong]
            xfixes.XFixesDestroyRegion.argtypes = [c_void_p, c_ulong]
            reg = xfixes.XFixesCreateRegion(self.dpy, None, 0)
            xfixes.XFixesSetWindowShapeRegion(self.dpy, self.win, ShapeInput, 0, 0, reg)
            xfixes.XFixesDestroyRegion(self.dpy, reg)
            return
        except OSError:
            pass
        try:
            xext = ctypes.CDLL("libXext.so.6")
            xext.XShapeCombineRectangles.argtypes = [
                c_void_p, c_ulong, c_int, c_int, c_int, c_void_p, c_int, c_int, c_int
            ]
            xext.XShapeCombineRectangles(self.dpy, self.win, ShapeInput, 0, 0, None, 0, 0, 0)
        except OSError:
            pass

    def pump_events(self) -> None:
        while self.x11.XPending(self.dpy) > 0:
            self.x11.XNextEvent(self.dpy, byref(self._ev))

    def _fill(self, x: int, y: int, w: int, h: int) -> None:
        if w <= 0 or h <= 0:
            return
        x0 = max(0, x)
        y0 = max(0, y)
        x1 = min(self.W, x + w)
        y1 = min(self.H, y + h)
        if x1 > x0 and y1 > y0:
            self.x11.XFillRectangle(self.dpy, self.win, self.gc, x0, y0, x1 - x0, y1 - y0)

    def show(self, on: bool) -> None:
        if on and not self.mapped:
            self.x11.XMapWindow(self.dpy, self.win)
            self.mapped = self.used = True
        elif not on and self.mapped:
            # gamescope держит на экране последний кадр скрытого окна: сначала он должен получить пустой
            self.clear()
            self.x11.XSync(self.dpy, 0)
            time.sleep(0.06)
            self.x11.XUnmapWindow(self.dpy, self.win)
            self.mapped = False
        self.x11.XFlush(self.dpy)

    def clear(self) -> None:
        if self.drawn:
            x0, y0, x1, y1 = self.drawn
            m = THICK + GLOW + PAD + 2
            self.x11.XSetForeground(self.dpy, self.gc, 0)
            self._fill(int(x0) - m, int(y0) - m, int(x1 - x0) + 2 * m, int(y1 - y0) + 2 * m)
            self.drawn = None
        if self.hint_rect:
            self.x11.XSetForeground(self.dpy, self.gc, 0)
            self._fill(*self.hint_rect)
            self.hint_rect = None

    def draw_hint(self, hint: int, rect) -> None:
        """Плашка под рамкой; у нижнего края экрана — поверх нижней части карты, чтобы не закрывать её текст."""
        if hint not in self.hints:
            return
        pix, w, h = self.hints[hint][:3]
        x = int(max(6, min(self.W - w - 6, (rect[0] + rect[2]) / 2 - w / 2)))
        y = int(max(6, min(self.H - h - 6, rect[3] + PAD + THICK + GLOW + 4)))
        self.x11.XCopyArea(self.dpy, pix, self.win, self.gc, 0, 0, w, h, x, y)
        self.hint_rect = (x, y, w, h)

    def frame(self, x0: float, y0: float, x1: float, y1: float, t: int, col: int, L: float) -> None:
        self.x11.XSetForeground(self.dpy, self.gc, col)
        ix0, iy0, ix1, iy1, iL = int(x0), int(y0), int(x1), int(y1), int(L)
        self._fill(ix0 - t, iy0 - t, iL + t, t)
        self._fill(ix0 - t, iy0, t, iL)
        self._fill(ix1 - iL, iy0 - t, iL + t, t)
        self._fill(ix1, iy0, t, iL)
        self._fill(ix0 - t, iy1, iL + t, t)
        self._fill(ix0 - t, iy1 - iL, t, iL)
        self._fill(ix1 - iL, iy1, iL + t, t)
        self._fill(ix1, iy1 - iL, t, iL)

    def draw(self, rect, pulse, alpha: float = 1.0, hint: int = 0) -> None:
        self.clear()
        x0, y0, x1, y1 = rect
        x0 -= PAD
        y0 -= PAD
        x1 += PAD
        y1 += PAD
        p = 0.5 if pulse is None else pulse
        L = max(14.0, min(x1 - x0, y1 - y0) * CORNER)
        for i in range(GLOW, 0, -2):
            a = alpha * (0.12 + 0.35 * p) * (1.0 - i / (GLOW + 1))
            self.frame(x0 - i, y0 - i, x1 + i, y1 + i, 2, argb(a, 255, 200, 60), L + i)
        k = 0.75 + 0.25 * p
        self.frame(x0, y0, x1, y1, THICK, argb(0.97 * alpha, 255 * k, 214 * k, 74 * k), L)
        self.drawn = (x0 - THICK, y0 - THICK, x1 + THICK, y1 + THICK)
        self.draw_hint(hint, rect)
        self.x11.XFlush(self.dpy)


def read_focus(path: str):
    try:
        with open(path, "rb") as f:
            b = f.read(28)
        if len(b) >= 24:
            return struct.unpack("<IIffffI", b.ljust(28, b"\0")[:28])
    except OSError:
        pass
    return None


def main() -> None:
    ov = Overlay()
    W, H = ov.W, ov.H
    if "--test" in sys.argv:
        ov.show(True)
        end = time.time() + 10
        while time.time() < end:
            ov.draw((W * 0.4, H * 0.4, W * 0.6, H * 0.6), 0.5 + 0.5 * math.sin(time.time() * 2 * math.pi * 1.2), hint=1)
            time.sleep(1 / 30)
        return

    path = sys.argv[1]
    # В файле могла остаться рамка прошлого запуска игры — её не показываем
    old = read_focus(path)
    last_seq = old[0] if old else None
    cur = None
    src = dst = None
    hint = 0
    fly_t0 = 0.0
    active_until = 0.0
    alive_check = 0.0
    alive = True

    while True:
        now = time.time()
        if now >= alive_check:
            alive_check = now + 1.0
            alive = game_running()
        f = read_focus(path) if alive else None
        if f and f[0] != last_seq:
            last_seq = f[0]
            if f[1] and alive:
                x, y, w, h = f[2:6]
                hint = f[6]
                nd = (x * W, y * H, (x + w) * W, (y + h) * H)
                src = cur if cur else nd
                dst = nd
                fly_t0 = now
                active_until = now + PULSE_SEC
                ov.show(True)
            else:
                cur = src = dst = None
                ov.show(False)
        if not alive and ov.used:
            # Игра закрыта: выходим, чтобы окно исчезло вместе с последним кадром. Плагин запустит оверлей заново
            ov.show(False)
            return

        idle = now - fly_t0 if dst else 0.0
        if dst and idle >= HIDE_SEC:
            fade = (idle - HIDE_SEC) / FADE_SEC
            if fade < 1.0:
                ov.draw(cur or dst, None, 1.0 - fade)
                time.sleep(1 / 30)
            else:
                cur = src = dst = None
                ov.show(False)
            continue

        if dst and now < active_until:
            flying = idle < FLY_SEC
            if flying:
                k = min(1.0, idle / FLY_SEC)
                k = 1 - (1 - k) ** 3
                cur = tuple(a + (b - a) * k for a, b in zip(src, dst))
            else:
                cur = dst
            ov.draw(cur, 0.5 + 0.5 * math.sin(now * 2 * math.pi * 1.2), hint=0 if flying else hint)
            # 120 Гц во время перелёта (под экран ROG Ally), 30 Гц во время пульсации
            time.sleep(1 / 120 if flying else 1 / 30)
        elif (dst and cur != dst) or (dst and active_until and now >= active_until):
            cur = dst
            ov.draw(cur, None, hint=hint)
            active_until = 0.0
            time.sleep(0.25)
        else:
            ov.pump_events()
            time.sleep(0.25 if not dst else 0.06)


if __name__ == "__main__":
    main()
