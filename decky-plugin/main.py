"""Decky Loader bridge for the unified Rust `mtga-ru` backend binary.

Spawns `bin/mtga-ru --server --port 8738` and proxies all Decky QAM RPC calls to it.
All heavy lifting (dict.bin compilation, LLM translation, SQLite card search, VDF patching,
validation, auto-update) runs in native Rust at maximum speed.
"""

from __future__ import annotations

import glob
import json
import os
import struct
import subprocess
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, Optional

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


class Plugin:
    def __init__(self) -> None:
        self.plugin_dir = Path(decky.DECKY_PLUGIN_DIR)
        self.proc: Optional[subprocess.Popen] = None
        self._js_stop = threading.Event()
        self._js_thread: Optional[threading.Thread] = None
        self._overlay: Optional[subprocess.Popen] = None
        self._overlay_stop = threading.Event()

    def _start_focus_overlay(self) -> None:
        """Золотая рамка фокуса геймпада — отдельный слой gamescope поверх игры (см. mtga_focus_overlay.py)."""
        script = self.plugin_dir / "mtga_focus_overlay.py"
        if not script.is_file():
            return
        home = Path(getattr(decky, "DECKY_USER_HOME", str(Path.home())))
        focus = home / ".local/share/Steam/steamapps/common/MTGA/mtga_ru/focus.bin"
        self._overlay_stop.clear()

        def keeper() -> None:
            # слой нужен только пока идёт игра; если упал — перезапускаем, но не чаще раза в 5 с
            while not self._overlay_stop.is_set():
                if self._overlay is None or self._overlay.poll() is not None:
                    env = os.environ.copy()
                    env.setdefault("DISPLAY", ":0")
                    try:
                        self._overlay = subprocess.Popen(
                            ["python3", str(script), str(focus)],
                            env=env,
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                        )
                    except Exception as e:  # noqa: BLE001
                        decky.logger.error(f"focus overlay: {e}")
                self._overlay_stop.wait(5.0)

        threading.Thread(target=keeper, name="mtga-ru-focus-overlay", daemon=True).start()

    def _start_gamepad_bridge(self) -> None:
        if self._js_thread and self._js_thread.is_alive():
            return
        self._js_stop.clear()
        home = Path(getattr(decky, "DECKY_USER_HOME", str(Path.home())))
        out_path = home / ".local/share/Steam/steamapps/common/MTGA/mtga_ru/gamepad.bin"

        def worker() -> None:
            # Standard Linux Xbox 360 js* mapping -> XInput bitmask in 16-byte gamepad.bin
            # Format: <IHBBhhhh (seq:u32, buttons:u16, lt:u8, rt:u8, lx:i16, ly:i16, rx:i16, ry:i16)
            BTN_MAP = {
                0: 0x1000,  # A
                1: 0x2000,  # B
                2: 0x4000,  # X
                3: 0x8000,  # Y
                4: 0x0100,  # LB
                5: 0x0200,  # RB
                6: 0x0020,  # Back / View
                7: 0x0010,  # Start / Menu
                9: 0x0040,  # L3 (нажатие левого стика)
                10: 0x0080,  # R3 (нажатие правого стика)
            }
            seq = 0
            while not self._js_stop.is_set():
                devs = sorted(glob.glob("/dev/input/js*"), reverse=True)
                fd = None
                chosen = None
                for d in devs:
                    try:
                        fd = os.open(d, os.O_RDONLY | os.O_NONBLOCK)
                        chosen = d
                        break
                    except OSError:
                        continue
                if fd is None:
                    self._js_stop.wait(1.5)
                    continue
                decky.logger.info(f"MTGA RU gamepad bridge attached: {chosen}")
                btns = 0
                lt = 0
                rt = 0
                lx = 0
                ly = 0
                rx = 0
                ry = 0
                try:
                    out_path.parent.mkdir(parents=True, exist_ok=True)
                    out_fd = os.open(str(out_path), os.O_CREAT | os.O_RDWR, 0o644)
                except OSError:
                    out_fd = None
                try:
                    import select
                    while not self._js_stop.is_set():
                        r, _, _ = select.select([fd], [], [], 0.25)
                        if not r:
                            continue
                        changed = False
                        while True:
                            try:
                                raw = os.read(fd, 8)
                            except BlockingIOError:
                                break
                            if len(raw) < 8:
                                raise OSError("eof")
                            _, val, ev_type, num = struct.unpack("<IhBB", raw)
                            et = ev_type & ~0x80
                            if et == 1:  # button
                                mask = BTN_MAP.get(num, 0)
                                if mask:
                                    if val:
                                        btns |= mask
                                    else:
                                        btns &= ~mask
                                    changed = True
                            elif et == 2:  # axis
                                if num == 0:
                                    lx = val
                                elif num == 1:
                                    ly = max(-32767, min(32767, -val))
                                elif num == 2:
                                    lt = max(0, min(255, (val + 32767) >> 8))
                                elif num == 3:
                                    rx = val
                                elif num == 4:
                                    ry = max(-32767, min(32767, -val))
                                elif num == 5:
                                    rt = max(0, min(255, (val + 32767) >> 8))
                                elif num == 6:  # D-Pad X
                                    btns &= ~(0x0004 | 0x0008)
                                    if val < -10000:
                                        btns |= 0x0004  # LEFT
                                    elif val > 10000:
                                        btns |= 0x0008  # RIGHT
                                elif num == 7:  # D-Pad Y
                                    btns &= ~(0x0001 | 0x0002)
                                    if val < -10000:
                                        btns |= 0x0001  # UP
                                    elif val > 10000:
                                        btns |= 0x0002  # DOWN
                                changed = True
                        if changed and out_fd is not None:
                            seq = (seq + 1) & 0xFFFFFFFF
                            pkt = struct.pack("<IHBBhhhh", seq, btns, lt, rt, lx, ly, rx, ry)
                            os.pwrite(out_fd, pkt, 0)
                except OSError:
                    pass
                finally:
                    try:
                        os.close(fd)
                    except OSError:
                        pass
                    if out_fd is not None:
                        try:
                            os.close(out_fd)
                        except OSError:
                            pass
                self._js_stop.wait(1.0)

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
        env["DECKY_USER_HOME"] = getattr(decky, "DECKY_USER_HOME", str(Path.home()))
        env["DECKY_PLUGIN_SETTINGS_DIR"] = getattr(
            decky, "DECKY_PLUGIN_SETTINGS_DIR", str(Path.home() / ".config" / "mtga-ru")
        )
        self.proc = subprocess.Popen(
            [str(bin_path), "--server", "--bind", "0.0.0.0", "--port", str(PORT)],
            cwd=str(self.plugin_dir / "bin"),
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        # Wait briefly for HTTP port to come up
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
