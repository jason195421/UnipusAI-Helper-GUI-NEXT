"""Local authenticated bridge and launcher for the Windows LayUI-WPF client."""
from __future__ import annotations

import json
import os
import secrets
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from .paths import PACKAGE_ROOT, PROJECT_ROOT
from .settings import load_config, save_config


class _WorkbenchServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = False

    def __init__(self, address, controller, token):
        self.controller = controller
        self.token = token
        super().__init__(address, _Handler)


class _Handler(BaseHTTPRequestHandler):
    server: _WorkbenchServer

    def log_message(self, _format, *_args):
        return

    def _authorized(self):
        supplied = self.headers.get("Authorization", "")
        return secrets.compare_digest(supplied, "Bearer " + self.server.token)

    def _send(self, status, payload):
        raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":"),
                         allow_nan=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(raw)

    def _body(self):
        size = int(self.headers.get("Content-Length", "0"))
        if size > 2 * 1024 * 1024:
            raise ValueError("请求内容过大")
        return json.loads(self.rfile.read(size).decode("utf-8")) if size else {}

    def do_GET(self):  # noqa: N802
        if not self._authorized():
            self._send(401, {"ok": False, "error": "未授权"})
            return
        if self.path == "/state":
            self._send(200, self.server.controller.snapshot() if self.server.controller else {
                "version": "", "ready": False, "busy": False, "status": "等待配置",
                "tasks": [], "logs": [], "progress": {"completed": 0, "total": 0},
                "study": {"available": False}, "account": "未连接账号", "model": "未配置",
            })
        elif self.path == "/settings":
            self._send(200, load_config())
        else:
            self._send(404, {"ok": False, "error": "未找到接口"})

    def do_POST(self):  # noqa: N802
        if not self._authorized():
            self._send(401, {"ok": False, "error": "未授权"})
            return
        try:
            body = self._body()
            controller = self.server.controller
            path = self.path
            if path == "/settings":
                current = load_config()
                current.update(body)
                if not str(current.get("username") or "").strip() or not str(current.get("password") or "").strip():
                    raise ValueError("请填写 U 校园用户名和密码")
                ai_fields = (current.get("api_key"), current.get("base_url"), current.get("model"))
                if any(str(value or "").strip() for value in ai_fields) and not all(
                        str(value or "").strip() for value in ai_fields):
                    raise ValueError("如需启用 AI，请补全 API Key、API 地址和模型名称，或全部留空")
                save_config(current)
                result = {"ok": True, "message": "设置已保存，重新启动后生效"}
            elif controller is None:
                raise ValueError("当前只允许编辑设置")
            elif path == "/action":
                result = controller.start_action(str(body.get("action", "")))
            elif path == "/selection":
                result = controller.set_selection(body.get("ids", []), bool(body.get("selected")))
            elif path == "/selection/mode":
                result = controller.select_tasks(str(body.get("mode", "none")), body.get("ids", []))
            elif path == "/exclude-ungraded":
                result = controller.set_exclude_ungraded(bool(body.get("enabled")))
            elif path == "/stop":
                result = controller.stop()
            elif path == "/restart-browser":
                result = controller.restart_browser()
            elif path == "/test-api":
                result = controller.test_api()
            elif path == "/study":
                result = controller.create_study_plan(
                    body.get("minutes"), auto_submit=bool(body.get("autoSubmit")),
                    mute_media=bool(body.get("muteMedia", True)))
            elif path == "/study/current":
                result = controller.create_current_study_plan(
                    body.get("minutes"), auto_submit=bool(body.get("autoSubmit")),
                    mute_media=bool(body.get("muteMedia", True)))
            elif path == "/study/resume":
                result = controller.resume_study()
            elif path == "/study/pause":
                result = controller.pause_study(bool(body.get("paused")))
            elif path == "/study/skip":
                result = controller.skip_study_segment()
            elif path == "/study/clear":
                result = controller.clear_study_plan()
            else:
                self._send(404, {"ok": False, "error": "未找到接口"})
                return
            self._send(200, result if isinstance(result, dict) else {"ok": bool(result)})
        except (ValueError, TypeError, json.JSONDecodeError) as exc:
            self._send(400, {"ok": False, "error": str(exc)})
        except Exception as exc:  # keep a malformed UI request from taking down the Python host
            self._send(500, {"ok": False, "error": str(exc)[:300]})


def _published_client():
    root = Path(getattr(sys, "_MEIPASS", PACKAGE_ROOT.parent))
    app_name = "UnipusAI-Helper.UI.exe"
    for candidate in (root / "layui" / app_name,
                      PACKAGE_ROOT.parent / "layui" / app_name,
                      PACKAGE_ROOT.parent / "layui" / "publish" / app_name,
                      PACKAGE_ROOT.parent / "layui" / "bin" / "Release" / "net10.0-windows7.0" / "win-x64" / app_name,
                      PACKAGE_ROOT.parent / "layui" / "bin" / "Release" / "net10.0-windows7.0" / app_name):
        if candidate.is_file():
            return [str(candidate)]
    project = PACKAGE_ROOT.parent / "layui" / "UnipusAI-Helper.UI.csproj"
    local_dotnet = PACKAGE_ROOT.parent / ".tools" / "dotnet" / "dotnet.exe"
    dotnet = os.environ.get("DOTNET_HOST_PATH") or (str(local_dotnet) if local_dotnet.is_file() else "dotnet")
    if project.is_file() and not getattr(sys, "frozen", False):
        return [dotnet, "run", "--project", str(project), "--no-launch-profile"]
    raise FileNotFoundError("LayUI-WPF 界面文件缺失，请重新安装或重新构建 Windows 版本。")


def launch(controller=None, setup=False):
    """Serve Python workbench operations while the standalone WPF window is open."""
    command = _published_client()
    token = secrets.token_urlsafe(32)
    server = _WorkbenchServer(("127.0.0.1", 0), controller, token)
    port = server.server_address[1]
    worker = threading.Thread(target=server.serve_forever, name="layui-wpf-api", daemon=True)
    worker.start()
    if len(command) > 1 and command[1] == "run":
        command.append("--")
    command += ["--bridge", f"http://127.0.0.1:{port}", "--token", token]
    if setup:
        command.append("--setup")
    env = os.environ.copy()
    env["UNIPUS_DATA_DIR"] = str(PROJECT_ROOT)
    try:
        process = subprocess.Popen(command, cwd=str(PROJECT_ROOT), env=env)
        return process.wait()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=2)
