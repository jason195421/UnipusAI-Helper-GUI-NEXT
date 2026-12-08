"""Native WinUI workbench host and authenticated loopback API."""

from __future__ import annotations

import hmac
import json
import logging
import os
import queue
import secrets
import shutil
import subprocess
import sys
import threading
import urllib.parse
import webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from . import config_services
from .paths import PACKAGE_ROOT, PROJECT_ROOT
from .settings import load_config, save_config
from .workbench_controller import WorkbenchController

_APP_NAME = "UnipusAI.Helper.exe"
_MAX_BODY_BYTES = 1024 * 1024
_LOG = logging.getLogger(__name__)


def _native_root() -> Path:
    return Path(getattr(sys, "_MEIPASS", PACKAGE_ROOT.parent)) / "winui"


def _desktop_executable() -> Path | None:
    override = os.environ.get("UNIPUS_DESKTOP_EXE")
    if override:
        path = Path(override).expanduser().resolve()
        if not path.is_file():
            raise FileNotFoundError(f"WinUI 程序不存在：{path}")
        return path
    root = _native_root()
    candidates = (
        root / _APP_NAME,
        root / "publish" / _APP_NAME,
        root / "UnipusAI.Helper" / "bin" / "Release" / "net8.0-windows10.0.19041.0" / "win-x64" / "publish" / _APP_NAME,
        root / "UnipusAI.Helper" / "bin" / "Debug" / "net8.0-windows10.0.19041.0" / "win-x64" / _APP_NAME,
        root / "UnipusAI.Helper" / "bin" / "Debug" / "net8.0-windows10.0.19041.0" / _APP_NAME,
    )
    return next((path for path in candidates if path.is_file()), None)


def validate_ui_assets() -> Path:
    """Check the published executable, or source project in a development tree."""
    executable = _desktop_executable()
    if executable:
        for suffix in (".dll", ".deps.json", ".runtimeconfig.json"):
            companion = executable.with_name("UnipusAI.Helper" + suffix)
            if not companion.is_file():
                raise FileNotFoundError(f"WinUI 程序缺少运行文件：{companion}")
        for name in ("UnipusAI.Helper.pri", "Microsoft.UI.pri",
                     "Microsoft.UI.Xaml.Controls.pri"):
            companion = executable.with_name(name)
            if not companion.is_file():
                raise FileNotFoundError(f"WinUI 程序缺少运行文件：{companion}")
        return executable
    if getattr(sys, "frozen", False):
        raise FileNotFoundError(f"打包文件缺少 WinUI 程序：{_native_root() / _APP_NAME}")
    source = _native_root() / "UnipusAI.Helper"
    for name in ("UnipusAI.Helper.csproj", "App.xaml", "MainWindow.xaml",
                 "ApiConnection.cs", "MainWindow.xaml.cs"):
        path = source / name
        if not path.is_file():
            raise FileNotFoundError(f"缺少 WinUI 源文件：{path}")
    return source / "UnipusAI.Helper.csproj"


class _LoopbackServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = False


class DesktopService:
    """Expose controller actions only to the native window bearing this token."""

    def __init__(self, controller: WorkbenchController, *, setup_mode=False):
        self.controller = controller
        self.setup_mode = bool(setup_mode)
        self.setup_saved = threading.Event()
        self.token = secrets.token_urlsafe(32)
        self._http = _LoopbackServer(("127.0.0.1", 0), self._make_handler())
        self._thread = threading.Thread(target=self._http.serve_forever, daemon=True,
                                        name="desktop-api")

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._http.server_port}"

    def start(self):
        self._thread.start()
        return self

    def close(self):
        if self._thread.is_alive():
            self._http.shutdown()
            self._thread.join(timeout=2)
        self._http.server_close()

    def dispatch(self, method: str, path: str, data: dict | None = None):
        """Route one authenticated request; separate from HTTP for focused tests."""
        data = data or {}
        if method == "GET":
            if path == "/api/health":
                return {"ok": True, "setupMode": self.setup_mode}
            if path == "/api/snapshot":
                snapshot = self.controller.snapshot()
                snapshot["setupMode"] = self.setup_mode
                return snapshot
            if path == "/api/config":
                return load_config()
        elif method == "POST":
            if path == "/api/select-tasks":
                return self.controller.set_selection(data.get("ids"), data.get("selected"))
            if path == "/api/select-mode":
                return self.controller.select_tasks(data.get("mode"), data.get("ids"))
            if path == "/api/exclude-ungraded":
                return self.controller.set_exclude_ungraded(data.get("enabled"))
            if path == "/api/action":
                return self.controller.start_action(data.get("action"))
            if path == "/api/stop":
                return self.controller.stop()
            if path == "/api/restart-browser":
                return self.controller.restart_browser()
            if path == "/api/test-api":
                return self.controller.test_api()
            if path == "/api/config":
                return self._save_config(data.get("data"))
            if path == "/api/probe-api":
                return self._probe_api(data.get("data"))
            if path == "/api/models":
                return self._fetch_models(data.get("data"))
            if path == "/api/open-external":
                return self._open_external(data.get("url"))
        return {"ok": False, "error": "无法识别此请求。"}

    def _save_config(self, data):
        if not isinstance(data, dict):
            return {"ok": False, "error": "配置数据格式无效。"}
        if self.setup_mode:
            merged = load_config()
            merged.update(data)
            if not str(merged.get("username") or "").strip() or not str(merged.get("password") or "").strip():
                return {"ok": False, "error": "请填写 U 校园账号和密码。"}
        try:
            save_config(data)
        except (OSError, TypeError, ValueError) as exc:
            return {"ok": False, "error": str(exc)}
        if self.setup_mode:
            self.setup_saved.set()
        return {"ok": True, "setupComplete": self.setup_mode,
                "status": "配置已保存" if self.setup_mode else "配置已保存，重新启动后生效"}

    @staticmethod
    def _api_fields(data):
        if not isinstance(data, dict):
            return None
        return (data.get("base_url", ""), data.get("api_key", ""), data.get("model", ""))

    def _probe_api(self, data):
        fields = self._api_fields(data)
        if fields is None:
            return {"ok": False, "error": "接口配置格式无效。"}
        results = queue.SimpleQueue()
        try:
            config_services._probe_api_worker(*fields, results)
            return results.get_nowait()
        except Exception as exc:  # noqa: BLE001
            _LOG.exception("API connectivity probe failed")
            return {"ok": False, "error": f"接口检测失败：{type(exc).__name__}"}

    def _fetch_models(self, data):
        fields = self._api_fields(data)
        if fields is None:
            return {"ok": False, "error": "接口配置格式无效。", "ids": []}
        results = queue.SimpleQueue()
        try:
            config_services._fetch_models_worker(fields[0], fields[1], results)
            return results.get_nowait()
        except Exception as exc:  # noqa: BLE001
            _LOG.exception("Model list request failed")
            return {"ok": False, "error": f"拉取模型失败：{type(exc).__name__}", "ids": []}

    def _open_external(self, url):
        current = self.controller.snapshot().get("updateUrl", "")
        try:
            parsed = urllib.parse.urlsplit(str(url or ""))
            port = parsed.port
        except ValueError:
            return {"ok": False, "error": "更新地址无效。"}
        if (not current or url != current or parsed.scheme != "https"
                or parsed.hostname != "github.com" or parsed.username or parsed.password or port):
            return {"ok": False, "error": "更新地址无效。"}
        if not webbrowser.open_new_tab(url):
            return {"ok": False, "error": "无法打开系统浏览器。"}
        return {"ok": True}

    def _make_handler(self):
        service = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, _format, *_args):
                return

            def _respond(self, code, result):
                payload = json.dumps(result, ensure_ascii=False, default=str).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
                self.end_headers()
                self.wfile.write(payload)

            def _handle(self, method):
                auth = self.headers.get("Authorization", "")
                if not hmac.compare_digest(auth, "Bearer " + service.token):
                    self._respond(401, {"ok": False, "error": "未授权。"})
                    return
                path = urllib.parse.urlsplit(self.path).path
                if method == "POST":
                    try:
                        length = int(self.headers.get("Content-Length", "0"))
                        if length < 0 or length > _MAX_BODY_BYTES:
                            self._respond(413, {"ok": False, "error": "请求内容过大。"})
                            return
                        data = json.loads(self.rfile.read(length)) if length else {}
                        if not isinstance(data, dict):
                            raise ValueError("JSON object required")
                    except (TypeError, ValueError, UnicodeDecodeError):
                        self._respond(400, {"ok": False, "error": "请求内容格式无效。"})
                        return
                else:
                    data = None
                try:
                    result = service.dispatch(method, path, data)
                except Exception:  # noqa: BLE001
                    _LOG.exception("Desktop API request failed: %s %s", method, path)
                    self._respond(500, {"ok": False, "error": "桌面服务处理失败。"})
                    return
                code = 404 if result.get("error") == "无法识别此请求。" else 200
                self._respond(code, result)

            def do_GET(self):
                self._handle("GET")

            def do_POST(self):
                self._handle("POST")

        return Handler


def _window_command(service: DesktopService):
    asset = validate_ui_assets()
    args = ["--api-base", service.base_url, "--api-token", service.token]
    if asset.suffix.lower() == ".exe":
        return [str(asset), *args], asset.parent
    project = asset
    dotnet = shutil.which("dotnet")
    bundled_sdk = PACKAGE_ROOT.parent / ".tools" / "dotnet" / ("dotnet.exe" if os.name == "nt" else "dotnet")
    if dotnet is None and bundled_sdk.is_file():
        dotnet = str(bundled_sdk)
    if dotnet is None:
        raise RuntimeError("尚未构建 WinUI 程序，且未找到 .NET SDK。")
    return [dotnet, "run", "--project", str(project), "--", *args], project.parent


def _run_window(service: DesktopService, *, close_after=None, screenshot=None):
    if screenshot is not None:
        raise RuntimeError("原生 WinUI 窗口暂不支持自动截图。")
    command, workdir = _window_command(service)
    log_path = PROJECT_ROOT / "logs" / "winui.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with log_path.open("a", encoding="utf-8") as output:
        process = subprocess.Popen(command, cwd=workdir, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=subprocess.STDOUT)
        try:
            try:
                exit_code = process.wait(timeout=close_after / 1000 if close_after else None)
            except subprocess.TimeoutExpired:
                return 0
            if exit_code:
                raise RuntimeError(f"WinUI 窗口异常退出（代码 {exit_code}），详情见 {log_path}")
            return exit_code
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


class NativeModernGUI(WorkbenchController):
    def mainloop(self, *, screenshot=None, close_after=None):
        service = None
        try:
            service = DesktopService(self)
            service.start()
            self.check_for_update()
            return _run_window(service, close_after=close_after, screenshot=screenshot)
        finally:
            if service is not None:
                service.close()
            self.close()


def run_setup_mode(*, close_after=None):
    controller = WorkbenchController()
    controller._status = "等待配置"
    service = None
    try:
        service = DesktopService(controller, setup_mode=True)
        service.start()
        _run_window(service, close_after=close_after)
        return service.setup_saved.is_set()
    finally:
        if service is not None:
            service.close()
        controller.close()


def setup_first_run():
    return None, run_setup_mode()
