#!/usr/bin/env python3
"""Золотая рамка фокуса геймпада поверх MTG Arena (SteamOS / gamescope) — отдельный слой вне игры.

Окно X11 с меткой GAMESCOPE_EXTERNAL_OVERLAY (так же рисует MangoHud): gamescope выводит его поверх
игры, ввод проходит насквозь. Внутрь Unity ничего не встраивается — игра не может от этого упасть.

Агент игры пишет прямоугольник выбранной цели в <MTGA>/mtga_ru/focus.bin:
    <IIffff  seq, visible, x, y, w, h — доли окна (0..1), начало — левый верхний угол.

Энергия: без рамки — проверка файла 4 раза в секунду и сон; анимация (перелёт + пульсация, ~30 к/с)
только пока вы управляете, через 4 с без нажатий рамка замирает и перерисовки прекращаются.
Перерисовывается лишь область вокруг рамки, а не весь экран.

Запуск: mtga_focus_overlay.py <focus.bin>   |   --test (рамка в центре на 10 с)
"""
import math
import os
import struct
import sys
import time

from Xlib import X, display
from Xlib.ext import shape

THICK = 4          # толщина уголков
GLOW = 6           # ширина свечения снаружи
PAD = 4            # отступ уголков от объекта
CORNER = 0.22      # длина уголка — доля меньшей стороны (уголки не закрывают соседние карты)
PULSE_SEC = 5.0    # сколько пульсировать после последнего нажатия
HIDE_SEC = 5.0     # через сколько секунд без нажатий рамка гаснет
FADE_SEC = 0.35    # время угасания
FLY_SEC = 0.09     # время перелёта к новой цели


def argb(a, r, g, b):
    """Премультиплицированный ARGB (так ждёт композитор)."""
    a = max(0.0, min(1.0, a))
    return (int(a * 255) << 24) | (int(r * a) << 16) | (int(g * a) << 8) | int(b * a)


def game_running():
    try:
        for pid in os.listdir('/proc'):
            if pid.isdigit():
                try:
                    with open(f'/proc/{pid}/cmdline', 'rb') as f:
                        if b'MTGA.exe' in f.read(512):
                            return True
                except OSError:
                    pass
    except OSError:
        pass
    return False


class Overlay:
    def __init__(self):
        self.d = display.Display(os.environ.get('MTGA_OVERLAY_DISPLAY', ':0'))
        scr = self.d.screen()
        root = scr.root
        self.W, self.H = scr.width_in_pixels, scr.height_in_pixels
        visual = None
        for dep in scr.allowed_depths:
            if dep.depth == 32:
                visual = next((v.visual_id for v in dep.visuals if v.visual_class == X.TrueColor), None)
                if visual:
                    break
        if not visual:
            raise SystemExit('нет 32-битного visual (прозрачность)')
        cmap = root.create_colormap(visual, X.AllocNone)
        self.win = root.create_window(0, 0, self.W, self.H, 0, 32, X.InputOutput, visual,
                                      colormap=cmap, border_pixel=0, background_pixel=0,
                                      override_redirect=1)
        self.win.set_wm_name('mtga-ru-focus')
        self.win.change_property(self.d.intern_atom('GAMESCOPE_EXTERNAL_OVERLAY'),
                                 self.d.intern_atom('CARDINAL'), 32, [1])
        self.win.shape_rectangles(shape.SO.Set, shape.SK.Input, X.Unsorted, 0, 0, [])
        self.gc = self.win.create_gc(foreground=0)
        self.mapped = False
        self.drawn = None          # (x0, y0, x1, y1) последней отрисовки — что стирать

    def show(self, on):
        if on and not self.mapped:
            self.win.map()
            self.mapped = True
        elif not on and self.mapped:
            self.clear()
            self.win.unmap()
            self.mapped = False
        self.d.flush()

    def clear(self):
        if self.drawn:
            x0, y0, x1, y1 = self.drawn
            m = THICK + GLOW + PAD + 2
            self.gc.change(foreground=0)
            self.win.fill_rectangle(self.gc, int(x0) - m, int(y0) - m, int(x1 - x0) + 2 * m, int(y1 - y0) + 2 * m)
            self.drawn = None

    def frame(self, x0, y0, x1, y1, t, col, L):
        """Четыре уголка длиной L (как фокус в консольных меню)."""
        self.gc.change(foreground=col)
        x0, y0, x1, y1, L = int(x0), int(y0), int(x1), int(y1), int(L)
        f = self.win.fill_rectangle
        g = self.gc
        # верх-лево, верх-право, низ-лево, низ-право: горизонтальная и вертикальная палочки
        f(g, x0 - t, y0 - t, L + t, t); f(g, x0 - t, y0, t, L)
        f(g, x1 - L, y0 - t, L + t, t); f(g, x1, y0, t, L)
        f(g, x0 - t, y1, L + t, t);     f(g, x0 - t, y1 - L, t, L)
        f(g, x1 - L, y1, L + t, t);     f(g, x1, y1 - L, t, L)

    def draw(self, rect, pulse, alpha=1.0):
        """rect в пикселях экрана; pulse 0..1 — фаза свечения (None — статично); alpha — угасание."""
        self.clear()
        x0, y0, x1, y1 = rect
        x0 -= PAD; y0 -= PAD; x1 += PAD; y1 += PAD
        p = 0.5 if pulse is None else pulse
        L = max(14, min(x1 - x0, y1 - y0) * CORNER)
        # свечение уголков, его яркость пульсирует
        for i in range(GLOW, 0, -2):
            a = alpha * (0.12 + 0.35 * p) * (1.0 - i / (GLOW + 1))
            self.frame(x0 - i, y0 - i, x1 + i, y1 + i, 2, argb(a, 255, 200, 60), L + i)
        k = 0.75 + 0.25 * p
        self.frame(x0, y0, x1, y1, THICK, argb(0.97 * alpha, 255 * k, 214 * k, 74 * k), L)
        self.drawn = (x0 - THICK, y0 - THICK, x1 + THICK, y1 + THICK)
        self.d.flush()


def read_focus(path):
    try:
        with open(path, 'rb') as f:
            b = f.read(24)
        if len(b) == 24:
            return struct.unpack('<IIffff', b)
    except OSError:
        pass
    return None


def main():
    ov = Overlay()
    W, H = ov.W, ov.H
    if '--test' in sys.argv:
        ov.show(True)
        end = time.time() + 10
        while time.time() < end:
            ov.draw((W * 0.4, H * 0.4, W * 0.6, H * 0.6), 0.5 + 0.5 * math.sin(time.time() * 2 * math.pi * 1.2))
            time.sleep(1 / 30)
        return
    path = sys.argv[1]
    last_seq = None
    cur = None                 # текущий прямоугольник на экране (анимируемый)
    src = dst = None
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
                x, y, w, h = f[2:]
                nd = (x * W, y * H, (x + w) * W, (y + h) * H)
                src = cur if cur else nd
                dst = nd
                fly_t0 = now
                active_until = now + PULSE_SEC
                ov.show(True)
            else:
                cur = src = dst = None
                ov.show(False)
        if not alive and ov.mapped:
            cur = src = dst = None
            ov.show(False)
        idle = now - fly_t0 if dst else 0.0
        if dst and idle >= HIDE_SEC:
            # ничего не нажимали — плавно гасим и убираем слой (дальше полный покой)
            fade = (idle - HIDE_SEC) / FADE_SEC
            if fade < 1.0:
                ov.draw(cur or dst, None, 1.0 - fade)
                time.sleep(1 / 30)
            else:
                cur = src = dst = None
                ov.show(False)
            continue
        if dst and now < active_until:
            k = min(1.0, (now - fly_t0) / FLY_SEC)
            k = 1 - (1 - k) ** 3   # плавное замедление
            cur = tuple(a + (b - a) * k for a, b in zip(src, dst))
            ov.draw(cur, 0.5 + 0.5 * math.sin(now * 2 * math.pi * 1.2))
            time.sleep(1 / 30)
        elif dst and cur != dst or (dst and active_until and now >= active_until):
            cur = dst
            ov.draw(cur, None)   # замерли: один кадр и дальше покой
            active_until = 0.0
            time.sleep(0.25)
        else:
            # покой: ни анимации, ни перерисовки
            while ov.d.pending_events():
                ov.d.next_event()
            time.sleep(0.25 if not dst else 0.05)


if __name__ == '__main__':
    main()
