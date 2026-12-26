"""Decky Loader bridge for the unified Rust `mtga-ru` backend binary.

Spawns `bin/mtga-ru --server --port 8738`, proxies all Decky QAM RPC calls to it,
runs the multi-device Linux `/dev/input/js*` -> `gamepad.bin` bridge (supporting ROG Ally,
Steam Deck, Handheld Daemon DualSense/Xbox, and external Bluetooth controllers while
filtering out IMU/Motion Sensors), and manages `mtga_focus_overlay.py` in Gamescope.
"""

from __future__ import annotations

import array
import fcntl
import glob
import json
import os
import select
import struct
import subprocess
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

try:
    import decky  # type: ignore
except ImportError:
    class _FallbackDecky:
        DECKY_PLUGIN_DIR = str(Path(__file__).resolve().parent)
        DECKY_PLUGIN_SETTINGS_DIR = str(Path.home() / ".config" / "mtga-ru")
        DECKY_USER_HOME = str(Path.home())

        class logger:
            @staticmethod
            def info(msg: str) -> None:
                print(f"[INFO] {msg}")

            @staticmethod
            def error(msg: str) -> None:
                print(f"[ERR] {msg}")

    decky = _FallbackDecky()

PORT = 8738
BASE_URL = f"http://127.0.0.1:{PORT}"

# Linux <uapi/linux/joystick.h> & <uapi/linux/input.h> ioctls (x86_64)
JSIOCGAXES = 0x80016A11
JSIOCGBUTTONS = 0x80016A12
JSIOCGNAME_128 = 0x80806A13
JSIOCGAXMAP = 0x80406A32
JSIOCGBTNMAP = 0x84006A34

EVIOCGNAME_128 = 0x80804506
EVIOCGBIT_EV = 0x80084520
EVIOCGBIT_KEY = 0x80604521
EVIOCGBIT_ABS = 0x80084523
def _eviocgabs(axis: int) -> int:
    return 0x80184540 + axis

# XInput button bits in gamepad.bin
XI_UP = 0x0001
XI_DOWN = 0x0002
XI_LEFT = 0x0004
XI_RIGHT = 0x0008
XI_START = 0x0010
XI_BACK = 0x0020
XI_L3 = 0x0040
XI_R3 = 0x0080
XI_LB = 0x0100
XI_RB = 0x0200
XI_A = 0x1000
XI_B = 0x2000
XI_X = 0x4000
XI_Y = 0x8000

IGNORE_JS_KEYWORDS = (
    "motion sensor",
    "motion sensors",
    "imu",
    "accelerometer",
    "gyro",
    "touchpad",
    "trackpad",
    "mouse",
    "keyboard",
    "hdmi",
    "audio",
    "headset",
    "power button",
)


class _JsDevice:
    """Состояние и таблица осей/кнопок одного открытого `/dev/input/js*` геймпада."""

    def __init__(self, path: str, fd: int, name: str, axmap: List[int], btnmap: List[int]) -> None:
        self.path = path
        self.fd = fd
        self.name = name
        self.axmap = axmap
        self.btnmap = btnmap
        low = name.lower()
        # В драйвере hid-playstation (DualSense / HHD DualSense на ROG Ally) 0x133 = Triangle (Y), 0x134 = Square (X),
        # а в xpad / Xbox / ASUS 0x133 = BTN_X, 0x134 = BTN_Y.
        self.is_sony = any(k in low for k in ("sony", "dualsense", "dualshock", "playstation", "wireless controller"))
        self.btns = 0
        self.hat_dpad = 0
        self.btn_dpad = 0
        self.dig_lt = False
        self.dig_rt = False
        self.lt = 0
        self.rt = 0
        self.lt_signed = False
        self.rt_signed = False
        self.lx = 0
        self.ly = 0
        self.rx = 0
        self.ry = 0

    def handle_event(self, val: int, ev_type: int, num: int) -> None:
        is_init = (ev_type & 0x80) != 0
        et = ev_type & ~0x80

        if et == 1:  # JS_EVENT_BUTTON
            code = self.btnmap[num] if num < len(self.btnmap) else 0
            mask = self._map_button(code, num)
            if mask:
                if mask in (XI_UP, XI_DOWN, XI_LEFT, XI_RIGHT):
                    if val:
                        self.btn_dpad |= mask
                    else:
                        self.btn_dpad &= ~mask
                else:
                    if val:
                        self.btns |= mask
                    else:
                        self.btns &= ~mask
            elif code == 0x138:  # BTN_TL2 (цифровой LT)
                self.dig_lt = bool(val)
            elif code == 0x139:  # BTN_TR2 (цифровой RT)
                self.dig_rt = bool(val)

        elif et == 2:  # JS_EVENT_AXIS
            code = self.axmap[num] if num < len(self.axmap) else -1
            if code == 0x00 or (code < 0 and num == 0):  # ABS_X (LX)
                self.lx = val
            elif code == 0x01 or (code < 0 and num == 1):  # ABS_Y (LY)
                self.ly = max(-32767, min(32767, -val))
            elif code in (0x02, 0x0A) or (code < 0 and num == 2):  # ABS_Z / ABS_BRAKE (LT)
                self.lt, self.lt_signed = self._decode_trigger(val, is_init, self.lt, self.lt_signed)
            elif code == 0x03 or (code < 0 and num == 3):  # ABS_RX (RX)
                self.rx = val
            elif code == 0x04 or (code < 0 and num == 4):  # ABS_RY (RY)
                self.ry = max(-32767, min(32767, -val))
            elif code in (0x05, 0x09) or (code < 0 and num == 5):  # ABS_RZ / ABS_GAS (RT)
                self.rt, self.rt_signed = self._decode_trigger(val, is_init, self.rt, self.rt_signed)
            elif code == 0x10 or (code < 0 and num == 6):  # ABS_HAT0X (D-Pad X)
                self.hat_dpad &= ~(XI_LEFT | XI_RIGHT)
                if val < -10000:
                    self.hat_dpad |= XI_LEFT
                elif val > 10000:
                    self.hat_dpad |= XI_RIGHT
            elif code == 0x11 or (code < 0 and num == 7):  # ABS_HAT0Y (D-Pad Y)
                self.hat_dpad &= ~(XI_UP | XI_DOWN)
                if val < -10000:
                    self.hat_dpad |= XI_UP
                elif val > 10000:
                    self.hat_dpad |= XI_DOWN

    @staticmethod
    def _decode_trigger(val: int, is_init: bool, prev: int, signed: bool) -> Tuple[int, bool]:
        # На старте joydev шлёт JS_EVENT_INIT с val=0 для ещё не тронутых курков:
        # нельзя превращать его в (0 + 32767) >> 8 = 127 (иначе вечно зажат Ctrl и жмётся Shift+Enter!).
        if is_init and val == 0:
            return 0, signed
        if val < -100:
            signed = True
        if signed:
            out = max(0, min(255, (val + 32767) >> 8))
        else:
            out = max(0, min(255, val >> 7)) if val > 0 else 0
        return out, signed

    def _map_button(self, code: int, raw_num: int) -> int:
        if code == 0x130:
            return XI_A
        if code == 0x131:
            return XI_B
        if code == 0x133:
            return XI_Y if self.is_sony else XI_X
        if code == 0x134:
            return XI_X if self.is_sony else XI_Y
        if code == 0x136:
            return XI_LB
        if code == 0x137:
            return XI_RB
        if code == 0x13A:
            return XI_BACK
        if code == 0x13B:
            return XI_START
        if code == 0x13D:
            return XI_L3
        if code == 0x13E:
            return XI_R3
        if code == 0x220:
            return XI_UP
        if code == 0x221:
            return XI_DOWN
        if code == 0x222:
            return XI_LEFT
        if code == 0x223:
            return XI_RIGHT
        if code == 0:
            fallback = {
                0: XI_A,
                1: XI_B,
                2: XI_X,
                3: XI_Y,
                4: XI_LB,
                5: XI_RB,
                6: XI_BACK,
                7: XI_START,
                9: XI_L3,
                10: XI_R3,
            }
            return fallback.get(raw_num, 0)
        return 0

    def effective_triggers(self) -> Tuple[int, int]:
        lt = self.lt if self.lt > 0 else (255 if self.dig_lt else 0)
        rt = self.rt if self.rt > 0 else (255 if self.dig_rt else 0)
        return lt, rt


def _probe_js_device(path: str) -> Optional[_JsDevice]:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        nbuf = bytearray(128)
        try:
            fcntl.ioctl(fd, JSIOCGNAME_128, nbuf)
            name = nbuf.split(b"\x00", 1)[0].decode("utf-8", "replace").strip()
        except OSError:
            name = path

        abuf = bytearray(1)
        bbuf = bytearray(1)
        n_axes = 8
        n_btns = 12
        try:
            fcntl.ioctl(fd, JSIOCGAXES, abuf)
            fcntl.ioctl(fd, JSIOCGBUTTONS, bbuf)
            n_axes = abuf[0]
            n_btns = bbuf[0]
        except OSError:
            pass

        low = name.lower()
        # Отсекаем гироскопы/акселерометры ROG Ally (BMI323 IMU / Motion Sensors), тачпады и мыши
        if any(k in low for k in IGNORE_JS_KEYWORDS) or n_btns < 6 or n_axes < 2:
            os.close(fd)
            return None

        axmap: List[int] = []
        try:
            ax_arr = bytearray(64)
            fcntl.ioctl(fd, JSIOCGAXMAP, ax_arr)
            axmap = list(ax_arr[:n_axes])
        except OSError:
            pass

        btnmap: List[int] = []
        try:
            btn_arr = array.array("H", [0] * 512)
            fcntl.ioctl(fd, JSIOCGBTNMAP, btn_arr)
            btnmap = list(btn_arr[:n_btns])
        except OSError:
            pass

        return _JsDevice(path, fd, name, axmap, btnmap)
    except Exception:
        try:
            os.close(fd)
        except OSError:
            pass
        return None


class _EvDevice:
    """Резервный чтец `/dev/input/event*` (evdev) для ядер CachyOS, где модуль `joydev` отключён."""

    def __init__(self, path: str, fd: int, name: str, abs_ranges: Dict[int, Tuple[int, int]]) -> None:
        self.path = path
        self.fd = fd
        self.name = name
        self.abs_ranges = abs_ranges
        low = name.lower()
        self.is_sony = any(k in low for k in ("sony", "dualsense", "dualshock", "playstation", "wireless controller"))
        self.btns = 0
        self.hat_dpad = 0
        self.btn_dpad = 0
        self.dig_lt = False
        self.dig_rt = False
        self.lt = 0
        self.rt = 0
        self.lx = 0
        self.ly = 0
        self.rx = 0
        self.ry = 0

    def _norm_stick(self, axis: int, val: int) -> int:
        mn, mx = self.abs_ranges.get(axis, (-32768, 32767))
        if mx <= mn:
            return 0
        mid = (mn + mx) * 0.5
        half = (mx - mn) * 0.5
        return max(-32767, min(32767, int(round((val - mid) / half * 32767.0))))

    def _norm_trig(self, axis: int, val: int) -> int:
        mn, mx = self.abs_ranges.get(axis, (0, 255))
        if mx <= mn:
            return 0
        return max(0, min(255, int(round((val - mn) / (mx - mn) * 255.0))))

    def handle_ev(self, ev_type: int, code: int, val: int) -> None:
        if ev_type == 0x01:  # EV_KEY
            mask = 0
            if code == 0x130:
                mask = XI_A
            elif code == 0x131:
                mask = XI_B
            elif code == 0x133:
                mask = XI_Y if self.is_sony else XI_X
            elif code == 0x134:
                mask = XI_X if self.is_sony else XI_Y
            elif code == 0x136:
                mask = XI_LB
            elif code == 0x137:
                mask = XI_RB
            elif code == 0x138:
                self.dig_lt = bool(val)
            elif code == 0x139:
                self.dig_rt = bool(val)
            elif code == 0x13A:
                mask = XI_BACK
            elif code == 0x13B:
                mask = XI_START
            elif code == 0x13D:
                mask = XI_L3
            elif code == 0x13E:
                mask = XI_R3
            elif code == 0x220:
                mask = XI_UP
            elif code == 0x221:
                mask = XI_DOWN
            elif code == 0x222:
                mask = XI_LEFT
            elif code == 0x223:
                mask = XI_RIGHT
            if mask:
                if mask in (XI_UP, XI_DOWN, XI_LEFT, XI_RIGHT):
                    self.btn_dpad = (self.btn_dpad | mask) if val else (self.btn_dpad & ~mask)
                else:
                    self.btns = (self.btns | mask) if val else (self.btns & ~mask)
        elif ev_type == 0x03:  # EV_ABS
            if code == 0x00:
                self.lx = self._norm_stick(code, val)
            elif code == 0x01:
                self.ly = max(-32767, min(32767, -self._norm_stick(code, val)))
            elif code in (0x02, 0x0A):
                self.lt = self._norm_trig(code, val)
            elif code == 0x03:
                self.rx = self._norm_stick(code, val)
            elif code == 0x04:
                self.ry = max(-32767, min(32767, -self._norm_stick(code, val)))
            elif code in (0x05, 0x09):
                self.rt = self._norm_trig(code, val)
            elif code == 0x10:
                self.hat_dpad &= ~(XI_LEFT | XI_RIGHT)
                if val < 0:
                    self.hat_dpad |= XI_LEFT
                elif val > 0:
                    self.hat_dpad |= XI_RIGHT
            elif code == 0x11:
                self.hat_dpad &= ~(XI_UP | XI_DOWN)
                if val < 0:
                    self.hat_dpad |= XI_UP
                elif val > 0:
                    self.hat_dpad |= XI_DOWN

    def effective_triggers(self) -> Tuple[int, int]:
        lt = self.lt if self.lt > 0 else (255 if self.dig_lt else 0)
        rt = self.rt if self.rt > 0 else (255 if self.dig_rt else 0)
        return lt, rt


def _probe_ev_device(path: str) -> Optional[_EvDevice]:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        nbuf = bytearray(128)
        try:
            fcntl.ioctl(fd, EVIOCGNAME_128, nbuf)
            name = nbuf.split(b"\x00", 1)[0].decode("utf-8", "replace").strip()
        except OSError:
            name = path
        low = name.lower()
        if any(k in low for k in IGNORE_JS_KEYWORDS):
            os.close(fd)
            return None
        key_bits = bytearray(96)
        abs_bits = bytearray(8)
        fcntl.ioctl(fd, EVIOCGBIT_KEY, key_bits)
        fcntl.ioctl(fd, EVIOCGBIT_ABS, abs_bits)
        # Проверяем наличие BTN_SOUTH (0x130) и оси ABS_X (0x00)
        has_btn_a = (key_bits[0x130 >> 3] & (1 << (0x130 & 7))) != 0
        has_abs_x = (abs_bits[0] & 1) != 0
        if not (has_btn_a and has_abs_x):
            os.close(fd)
            return None
        abs_ranges: Dict[int, Tuple[int, int]] = {}
        for ax in (0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x09, 0x0A):
            if (abs_bits[ax >> 3] & (1 << (ax & 7))) != 0:
                ab = bytearray(24)
                try:
                    fcntl.ioctl(fd, _eviocgabs(ax), ab)
                    _, mn, mx, _, _, _ = struct.unpack("<iiiiii", ab)
                    abs_ranges[ax] = (mn, mx)
                except OSError:
                    pass
        return _EvDevice(path, fd, name, abs_ranges)
    except Exception:
        try:
            os.close(fd)
        except OSError:
            pass
        return None


class Plugin:
    def __init__(self) -> None:
        self.plugin_dir = Path(decky.DECKY_PLUGIN_DIR)
        self.proc: Optional[subprocess.Popen] = None
        self._js_stop = threading.Event()
        self._js_thread: Optional[threading.Thread] = None
        self._overlay: Optional[subprocess.Popen] = None
        self._overlay_path: Optional[Path] = None
        self._overlay_stop = threading.Event()
        self._cached_ru_dir: Optional[Path] = None
        self._ru_dir_checked_at = 0.0

    def _user_ids(self) -> Tuple[Optional[int], Optional[int]]:
        """Если плагин запущен от root (`flags: ['root']` для чтения `/dev/input/js0` на ROG Ally),
        дочерние процессы сервера и X11-оверлея запускаем от обычного пользователя владельца `DECKY_USER_HOME`."""
        if os.geteuid() != 0:
            return None, None
        home = Path(getattr(decky, "DECKY_USER_HOME", str(Path.home())))
        try:
            st = home.stat()
            if st.st_uid > 0:
                return st.st_uid, st.st_gid
        except OSError:
            pass
        return None, None

    def _default_ru_dir(self) -> Path:
        home = Path(getattr(decky, "DECKY_USER_HOME", str(Path.home())))
        return home / ".local/share/Steam/steamapps/common/MTGA/mtga_ru"

    def _resolve_ru_dir(self) -> Path:
        """Находит реальную папку `<MTGA>/mtga_ru` (в т.ч. на microSD карте ROG Ally / Steam Deck)."""
        now = time.monotonic()
        if self._cached_ru_dir is not None and (now - self._ru_dir_checked_at) < 10.0:
            return self._cached_ru_dir
        self._ru_dir_checked_at = now
        try:
            with urllib.request.urlopen(f"{BASE_URL}/api/status", timeout=0.6) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                gdir = data.get("patch", {}).get("game_dir", "")
                if gdir:
                    p = Path(gdir) / "mtga_ru"
                    self._cached_ru_dir = p
                    return p
        except Exception:
            pass
        if self._cached_ru_dir is not None:
            return self._cached_ru_dir
        return self._default_ru_dir()

    def _start_focus_overlay(self) -> None:
        """Золотая рамка фокуса геймпада — отдельный слой gamescope поверх игры (см. mtga_focus_overlay.py)."""
        script = self.plugin_dir / "mtga_focus_overlay.py"
        if not script.is_file():
            return
        self._overlay_stop.clear()

        def keeper() -> None:
            while not self._overlay_stop.is_set():
                focus = self._resolve_ru_dir() / "focus.bin"
                if self._overlay is not None and self._overlay.poll() is None and self._overlay_path != focus:
                    try:
                        self._overlay.terminate()
                        self._overlay.wait(timeout=2)
                    except Exception:
                        pass
                    self._overlay = None

                if self._overlay is None or self._overlay.poll() is not None:
                    env = os.environ.copy()
                    env.setdefault("DISPLAY", ":0")
                    home = Path(getattr(decky, "DECKY_USER_HOME", str(Path.home())))
                    uid, gid = self._user_ids()
                    if uid is not None:
                        env["HOME"] = str(home)
                        env.setdefault("XDG_RUNTIME_DIR", f"/run/user/{uid}")
                    else:
                        try:
                            u = home.stat().st_uid
                            env.setdefault("XDG_RUNTIME_DIR", f"/run/user/{u}")
                        except OSError:
                            pass
                    xauth = home / ".Xauthority"
                    if xauth.is_file():
                        env.setdefault("XAUTHORITY", str(xauth))
                    popen_kw: Dict[str, Any] = {}
                    if uid is not None and gid is not None:
                        popen_kw["user"] = uid
                        popen_kw["group"] = gid
                    try:
                        self._overlay = subprocess.Popen(
                            ["python3", str(script), str(focus)],
                            env=env,
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.PIPE,
                            **popen_kw,
                        )
                        self._overlay_path = focus
                    except Exception as e:  # noqa: BLE001
                        decky.logger.error(f"focus overlay spawn: {e}")
                self._overlay_stop.wait(5.0)
                if self._overlay is not None and self._overlay.poll() is not None and self._overlay.stderr:
                    err = self._overlay.stderr.read().decode("utf-8", "replace").strip()
                    if err:
                        decky.logger.error(f"focus overlay exited: {err}")

        threading.Thread(target=keeper, name="mtga-ru-focus-overlay", daemon=True).start()

    def _start_gamepad_bridge(self) -> None:
        if self._js_thread and self._js_thread.is_alive():
            return
        self._js_stop.clear()

        def max_abs(a: int, b: int) -> int:
            return b if abs(b) > abs(a) else a

        def worker() -> None:
            # На CachyOS модуль joydev может быть не загружен по умолчанию — пробуем подгрузить
            try:
                subprocess.run(["modprobe", "joydev"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=2)
            except Exception:
                pass
            seq = 0
            devices: Dict[int, Any] = {}
            known_paths: Dict[str, int] = {}
            ignored_paths: set[str] = set()
            out_fd: Optional[int] = None
            cur_out_path: Optional[Path] = None
            last_scan = 0.0
            last_pkt = (0, 0, 0, 0, 0, 0, 0)
            last_write = 0.0

            def write_packet(pkt_vals: Tuple[int, int, int, int, int, int, int]) -> None:
                nonlocal seq, out_fd, cur_out_path, last_pkt, last_write
                want_path = self._resolve_ru_dir() / "gamepad.bin"
                if out_fd is None or cur_out_path != want_path:
                    if out_fd is not None:
                        try:
                            os.close(out_fd)
                        except OSError:
                            pass
                        out_fd = None
                    try:
                        want_path.parent.mkdir(parents=True, exist_ok=True)
                        uid, gid = self._user_ids()
                        if uid is not None and gid is not None:
                            try:
                                os.chown(str(want_path.parent), uid, gid)
                            except OSError:
                                pass
                        out_fd = os.open(str(want_path), os.O_CREAT | os.O_RDWR, 0o644)
                        if uid is not None and gid is not None:
                            try:
                                os.fchown(out_fd, uid, gid)
                            except OSError:
                                pass
                        cur_out_path = want_path
                    except OSError:
                        return
                seq = ((seq + 1) & 0xFFFFFFFF) or 1
                btns, lt, rt, lx, ly, rx, ry = pkt_vals
                raw = struct.pack("<IHBBhhhh", seq, btns, lt, rt, lx, ly, rx, ry)
                try:
                    os.pwrite(out_fd, raw, 0)
                    last_pkt = pkt_vals
                    last_write = time.monotonic()
                except OSError:
                    try:
                        os.close(out_fd)
                    except OSError:
                        pass
                    out_fd = None

            try:
                while not self._js_stop.is_set():
                    now = time.monotonic()
                    if now - last_scan >= 2.0:
                        last_scan = now
                        js_present = set(glob.glob("/dev/input/js*"))
                        ev_present = set(glob.glob("/dev/input/event*")) if not js_present else set()
                        present = js_present | ev_present
                        ignored_paths.intersection_update(present)
                        for p in sorted(js_present):
                            if p in known_paths or p in ignored_paths:
                                continue
                            dev = _probe_js_device(p)
                            if dev is None:
                                ignored_paths.add(p)
                                continue
                            devices[dev.fd] = dev
                            known_paths[p] = dev.fd
                            decky.logger.info(f"MTGA RU gamepad (js) attached: {p} ({dev.name}, sony={dev.is_sony})")
                        # Если ни одного /dev/input/js* геймпада нет (ядро CachyOS без joydev) — подключаем evdev
                        if not devices:
                            for p in sorted(glob.glob("/dev/input/event*")):
                                if p in known_paths or p in ignored_paths:
                                    continue
                                evd = _probe_ev_device(p)
                                if evd is None:
                                    ignored_paths.add(p)
                                    continue
                                devices[evd.fd] = evd
                                known_paths[p] = evd.fd
                                decky.logger.info(f"MTGA RU gamepad (evdev) attached: {p} ({evd.name}, sony={evd.is_sony})")

                    if not devices:
                        self._js_stop.wait(1.2)
                        continue

                    try:
                        readable, _, _ = select.select(list(devices.keys()), [], [], 0.2)
                    except OSError:
                        readable = []

                    dead_fds: List[int] = []
                    for fd in readable:
                        dev = devices.get(fd)
                        if dev is None:
                            continue
                        is_ev = isinstance(dev, _EvDevice)
                        pkt_sz = 24 if is_ev else 8
                        while True:
                            try:
                                raw = os.read(fd, pkt_sz)
                            except BlockingIOError:
                                break
                            except OSError:
                                dead_fds.append(fd)
                                break
                            if len(raw) < pkt_sz:
                                dead_fds.append(fd)
                                break
                            if is_ev:
                                _, _, ev_type, code, val = struct.unpack("<llHHi", raw)
                                dev.handle_ev(ev_type, code, val)
                            else:
                                _, val, ev_type, num = struct.unpack("<IhBB", raw)
                                dev.handle_event(val, ev_type, num)

                    for fd in dead_fds:
                        dev = devices.pop(fd, None)
                        if dev is not None:
                            known_paths.pop(dev.path, None)
                            try:
                                os.close(fd)
                            except OSError:
                                pass

                    # Объединяем состояние со всех открытых геймпадов (физический пад ROG Ally + Steam Input / HHD)
                    btns = 0
                    lt = 0
                    rt = 0
                    lx = 0
                    ly = 0
                    rx = 0
                    ry = 0
                    for dev in devices.values():
                        btns |= dev.btns | dev.hat_dpad | dev.btn_dpad
                        d_lt, d_rt = dev.effective_triggers()
                        lt = max(lt, d_lt)
                        rt = max(rt, d_rt)
                        lx = max_abs(lx, dev.lx)
                        ly = max_abs(ly, dev.ly)
                        rx = max_abs(rx, dev.rx)
                        ry = max_abs(ry, dev.ry)

                    # Обнуляем мелкий шум стиков в нейтрали, чтобы heartbeat не крутился впустую
                    active = (
                        btns != 0
                        or lt > 10
                        or rt > 10
                        or abs(lx) > 4500
                        or abs(ly) > 4500
                        or abs(rx) > 4500
                        or abs(ry) > 4500
                    )
                    cur_pkt = (btns, lt, rt, lx, ly, rx, ry) if active else (0, 0, 0, 0, 0, 0, 0)
                    now = time.monotonic()
                    if cur_pkt != last_pkt or (active and (now - last_write) >= 0.4):
                        write_packet(cur_pkt)
            finally:
                if last_pkt != (0, 0, 0, 0, 0, 0, 0):
                    write_packet((0, 0, 0, 0, 0, 0, 0))
                for fd in list(devices.keys()):
                    try:
                        os.close(fd)
                    except OSError:
                        pass
                if out_fd is not None:
                    try:
                        os.close(out_fd)
                    except OSError:
                        pass

        self._js_thread = threading.Thread(target=worker, name="mtga-ru-js-bridge", daemon=True)
        self._js_thread.start()

    def _ensure_server(self) -> None:
        if self.proc and self.proc.poll() is None:
            return
        bin_path = self.plugin_dir / "bin" / "mtga-ru"
        if not bin_path.is_file():
            decky.logger.error(f"Rust binary not found: {bin_path}")
            return
        env = os.environ.copy()
        home = getattr(decky, "DECKY_USER_HOME", str(Path.home()))
        env["DECKY_USER_HOME"] = home
        env["HOME"] = home
        env["DECKY_PLUGIN_SETTINGS_DIR"] = getattr(
            decky, "DECKY_PLUGIN_SETTINGS_DIR", str(Path(home) / ".config" / "mtga-ru")
        )
        uid, gid = self._user_ids()
        popen_kw: Dict[str, Any] = {}
        if uid is not None and gid is not None:
            popen_kw["user"] = uid
            popen_kw["group"] = gid
        self.proc = subprocess.Popen(
            [str(bin_path), "--server", "--bind", "0.0.0.0", "--port", str(PORT)],
            cwd=str(self.plugin_dir / "bin"),
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            **popen_kw,
        )
        for _ in range(25):
            try:
                urllib.request.urlopen(f"{BASE_URL}/orig", timeout=0.2).close()
                return
            except Exception:
                time.sleep(0.1)

    def _call(self, method: str, path: str, body: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        self._ensure_server()
        data = json.dumps(body).encode("utf-8") if body is not None else (b"{}" if method == "POST" else None)
        headers = {"Content-Type": "application/json"} if data is not None else {}
        req = urllib.request.Request(f"{BASE_URL}{path}", data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as e:
            try:
                return json.loads(e.read().decode("utf-8"))
            except Exception:
                return {"ok": False, "error": f"HTTP {e.code}"}
        except Exception as e:
            return {"ok": False, "error": str(e)}

    async def _main(self) -> None:
        decky.logger.info("MTGA RU Native Decky plugin starting")
        self._ensure_server()
        self._start_gamepad_bridge()
        self._start_focus_overlay()

    async def _unload(self) -> None:
        self._js_stop.set()
        self._overlay_stop.set()
        if self._overlay and self._overlay.poll() is None:
            self._overlay.terminate()
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except Exception:
                self.proc.kill()
        self.proc = None

    async def get_status(self) -> Dict[str, Any]:
        return self._call("GET", "/api/status")

    async def patch_game(self) -> Dict[str, Any]:
        self._cached_ru_dir = None
        return self._call("POST", "/api/patch")

    async def unpatch_game(self) -> Dict[str, Any]:
        return self._call("POST", "/api/unpatch")

    async def launch_game(self) -> Dict[str, Any]:
        return self._call("POST", "/api/launch")

    async def import_archive(self, path: str) -> Dict[str, Any]:
        return self._call("POST", "/api/import", {"path": path})

    async def select_pack(self, slug: str) -> Dict[str, Any]:
        return self._call("POST", "/api/packs/select", {"slug": slug})

    async def rebuild_pack(self) -> Dict[str, Any]:
        return self._call("POST", "/api/packs/rebuild")

    async def sync_dict(self, merge: bool = False) -> Dict[str, Any]:
        return self._call("POST", "/api/sync/pull", {"merge": merge})

    async def sync_dict_url(self, url: str) -> Dict[str, Any]:
        """Скачать конкретный словарь (мастер или от Claude) отдельным переводом."""
        allowed = (
            "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/dict-master.zip",
            "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-claude/dict-claude.zip",
        )
        if url not in allowed:
            return {"ok": False, "error": "Неизвестный словарь"}
        return self._call("POST", "/api/sync/pull", {"url": url, "merge": False})

    async def set_flags(
        self,
        fit: bool,
        font_fix: bool,
        marquee: bool,
        original: bool,
        touch_mode: bool,
        gamepad_mode: bool = True,
    ) -> Dict[str, Any]:
        return self._call("POST", "/api/flags", {
            "fit": fit,
            "font_fix": font_fix,
            "marquee": marquee,
            "original": original,
            "touch_mode": touch_mode,
            "gamepad_mode": gamepad_mode,
        })

    async def set_show_orig(self, enabled: bool) -> Dict[str, Any]:
        return self._call("POST", "/api/orig", {"enabled": enabled})

    async def get_ui_options(self) -> Dict[str, Any]:
        """Настройки агента, которые он перечитывает на ходу из папки `mtga_ru`."""
        d = self._resolve_ru_dir()
        try:
            zoom = (d / "magnifier").read_text(encoding="utf-8").strip()
        except OSError:
            zoom = "auto"
        return {
            "magnifier": zoom if zoom in ("on", "off") else "auto",
            "hints": not (d / "no_hints").exists(),
            "rumble": not (d / "no_rumble").exists(),
        }

    async def set_ui_option(self, name: str, value: Any) -> Dict[str, Any]:
        d = self._resolve_ru_dir()
        files = {"hints": "no_hints", "rumble": "no_rumble"}
        try:
            if name == "magnifier" and value in ("auto", "on", "off"):
                path, text = d / "magnifier", str(value)
            elif name in files:
                path, text = d / files[name], None if value else ""
            else:
                return {"error": "неизвестная настройка"}
            if text is None:
                path.unlink(missing_ok=True)
            else:
                path.write_text(text, encoding="utf-8")
                uid, gid = self._user_ids()
                if uid is not None:
                    os.chown(path, uid, gid if gid is not None else -1)
        except OSError as e:
            return {"error": str(e)}
        return {"ok": True}

    async def validate_pack(self) -> Dict[str, Any]:
        return self._call("POST", "/api/validate")

    async def llm_start(self, only_missing: bool) -> Dict[str, Any]:
        return self._call("POST", "/api/llm/start", {
            "ui": True, "names": True, "texts": True, "flavor": False, "only_missing": only_missing
        })

    async def llm_stop(self) -> Dict[str, Any]:
        return self._call("POST", "/api/llm/stop")

    async def check_update(self) -> Dict[str, Any]:
        return self._call("GET", "/api/update/check")

    async def get_log(self) -> str:
        res = self._call("GET", "/api/log")
        return str(res.get("log", res.get("error", "")))
