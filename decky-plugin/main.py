"""Decky Loader bridge for the unified Rust `mtga-ru` backend binary.

Spawns `bin/mtga-ru --server --port 8738` and proxies all Decky QAM RPC calls to it.
All heavy lifting (dict.bin compilation, LLM translation, SQLite card search, VDF patching,
validation, auto-update) runs in native Rust at maximum speed.
"""

from __future__ import annotations

import json
import os
import subprocess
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

    async def _unload(self) -> None:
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
