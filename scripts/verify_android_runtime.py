"""Exercise Android runtime contracts without Qt, a browser or network access."""
from __future__ import annotations

from contextlib import ExitStack
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from unipus_helper import android_runtime as runtime
from unipus_helper import android_audio


class DeferredThread:
    def __init__(self, *, target, args=(), daemon=True, name=""):
        self.target, self.args, self.name, self.started = target, args, name, False

    def start(self):
        self.started = True


class FakeDriver:
    def __init__(self, bridge):
        self.bridge, self.authenticated, self.closed = bridge, False, False
        self.current_url = "https://ucloud.unipus.cn/home"
        self.home_rendered = False
        self.switch_to = SimpleNamespace(default_content=lambda: None)
        self.scripts = []

    def execute_cdp_cmd(self, name, params):
        self.scripts.append((name, params))
        self.bridge.document_scripts.append(params["source"])
        self.bridge.events.append(("register", params["source"]))

    def execute_script(self, source):
        self.scripts.append(("execute_script", source))

    def get(self, url):
        self.current_url = url
        self.bridge.events.append(("navigate", url, tuple(self.bridge.document_scripts)))

    def quit(self):
        self.closed = True
        self.bridge.document_scripts.clear()
        self.bridge.events.append(("quit",))

    def render_home(self):
        self.home_rendered = True


class FakeBot:
    def __init__(self, path, *, skip_check, driver_factory):
        self.config = SimpleNamespace(**json.loads(Path(path).read_text(encoding="utf-8")))
        self.driver = driver_factory()
        self.popup_watcher = SimpleNamespace(run=lambda: None)
        self.login_calls, self.closed = 0, False
        self._background_threads = []

    def _login(self):
        self.login_calls += 1
        self.driver.get("https://example.invalid/fixture-login")
        return False

    @staticmethod
    def _has_live_auth(driver):
        return driver.authenticated

    @staticmethod
    def _home_ready(driver):
        return driver.authenticated and driver.home_rendered

    def request_shutdown(self):
        self.closed = True


class FakeController:
    def __init__(self, driver, solver, bot, app_globals):
        self.driver, self.solver, self.bot = driver, solver, bot
        self._lock = threading.RLock()
        self._status, self._error = "等待登录", ""
        self.ready, self.busy, self.closed = False, False, False
        self.actions, self.logs, self.selections, self.study_calls = [], [], [], []

    def snapshot(self):
        data = runtime._empty_snapshot()
        data.update(ready=self.ready, busy=self.busy, status=self._status,
                    error=self._error, tasks=[{"id": "task-1"}])
        return data

    def _add_log(self, message, level="info"):
        self.logs.append((message, level))

    def enable_scan_button(self):
        self.ready = True

    def start_action(self, action):
        self.actions.append(action)
        return {"ok": self.ready}

    def stop(self):
        self.busy = False
        return {"ok": True}

    def set_selection(self, ids, selected):
        self.selections.append((ids, selected))
        return {"ok": True}

    def select_tasks(self, mode, ids):
        self.selections.append((mode, ids))
        return {"ok": True}

    def set_exclude_ungraded(self, enabled):
        return {"ok": True, "enabled": enabled}

    def create_study_plan(self, minutes, auto_submit=False, mute_media=True):
        self.study_calls.append(("batch", minutes, auto_submit, mute_media))
        return {"ok": self.ready}

    def create_current_study_plan(self, minutes, auto_submit=False, mute_media=True):
        self.study_calls.append(("current", minutes, auto_submit, mute_media))
        return {"ok": self.ready}

    def resume_study(self):
        self.study_calls.append(("resume",))
        return {"ok": True}

    def pause_study(self, paused):
        self.study_calls.append(("pause", paused))
        return {"ok": True}

    def skip_study_segment(self):
        self.study_calls.append(("skip",))
        return {"ok": True}

    def clear_study_plan(self):
        self.study_calls.append(("clear",))
        return {"ok": True}

    def test_api(self):
        return {"ok": True}

    def close(self):
        self.closed = True
        self.driver.quit()


class AndroidRuntimeTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="android-runtime-test-")
        self.private = Path(self.directory.name)
        self.bridge = SimpleNamespace(document_scripts=[], events=[])
        self.old_tempdir = tempfile.tempdir
        self.old_config_path, self.old_error = runtime._config_path, runtime._boot_error
        self.stack = ExitStack()
        self.stack.enter_context(patch.dict(os.environ, {}, clear=False))
        driver_module, controller_module = ModuleType("driver"), ModuleType("controller")
        driver_module.AndroidWebDriver = FakeDriver
        controller_module.WorkbenchController = FakeController
        self.stack.enter_context(patch.dict(sys.modules, {
            "unipus_helper.android_driver": driver_module,
            "unipus_helper.workbench_controller": controller_module,
        }))
        self.core = SimpleNamespace(
            UCampusBot=FakeBot, AISolver=lambda driver, config: SimpleNamespace(config=config),
            setup_logging=lambda: None,
            RECORD_MIC_BOOTSTRAP_JS="/* fixture virtual microphone */",
        )
        self.audio_status = {"tts": {"ready": True, "available": True}, "transcription": {
            "whisperAvailable": True, "ffmpegAvailable": True, "modelReady": False}}
        self.stack.enter_context(patch.object(android_audio, "status", side_effect=lambda **kwargs: self.audio_status))
        self.cancel = self.stack.enter_context(patch.object(android_audio, "cancel", return_value={"stopped": True}))
        self.release = self.stack.enter_context(patch.object(android_audio, "release", return_value={"released": True}))
        self.stack.enter_context(patch.object(runtime.importlib, "import_module", return_value=self.core))
        self.stack.enter_context(patch.object(runtime.threading, "Thread", DeferredThread))
        self.addCleanup(self.cleanup_runtime)

    def cleanup_runtime(self):
        runtime.shutdown()
        runtime._config_path, runtime._boot_error = self.old_config_path, self.old_error
        self.stack.close()
        tempfile.tempdir = self.old_tempdir
        self.directory.cleanup()

    def initialize(self, **changes):
        config = {"username": "fixture-account", "password": "fixture-password",
                  "api_key": "fixture-secret", "model": "fixture-model",
                  "base_url": "https://example.invalid/v1"}
        config.update(changes)
        return json.loads(runtime.initialize(self.bridge, str(self.private), json.dumps(config)))

    def test_initialize_returns_before_login_and_uses_private_data(self):
        state = self.initialize()
        self.assertFalse(state["ready"])
        self.assertEqual(state["error"], "")
        self.assertEqual(runtime._current.bot.login_calls, 0)
        self.assertTrue(runtime._current.bot._background_threads[0].started)
        self.assertEqual(os.environ["UNIPUS_DATA_DIR"], str(self.private))
        self.assertEqual(os.environ["UNIPUS_ANDROID"], "1")
        self.assertEqual(runtime._current.config["skip_record_mode"], "off")
        self.assertEqual(runtime._current.config["tts_engine"], "android")
        self.assertTrue(state["capabilities"]["standalone"])
        self.assertFalse(state["capabilities"]["localWhisper"])
        self.assertNotIn("fixture-secret", runtime.snapshot())

    def test_default_login_starts_from_the_official_portal(self):
        expected = "https://ucloud.unipus.cn/home"
        self.assertEqual(runtime.DEFAULT_LOGIN_URL, expected)
        self.assertEqual(runtime.DEFAULT_CONFIG["url"], expected)
        for changes in ({}, {"url": ""}, {"url": None}):
            with self.subTest(changes=changes):
                self.assertEqual(runtime._normalize_config(changes)["url"], expected)

    def test_exact_legacy_default_migrates_and_preserves_other_fields(self):
        legacy = "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome"
        extra = {"nested": ["keep", 7]}
        self.initialize(url=legacy, custom_fixture=extra)
        saved = json.loads((self.private / "config.json").read_text(encoding="utf-8"))
        self.assertEqual(saved["url"], "https://ucloud.unipus.cn/home")
        self.assertEqual(saved["custom_fixture"], extra)
        self.assertEqual(runtime._current.bot.config.url, "https://ucloud.unipus.cn/home")

    def test_custom_login_urls_are_preserved_without_broad_sso_rewriting(self):
        for url in ("https://login.example.invalid/custom?service=fixture",
                    runtime.LEGACY_DEFAULT_LOGIN_URL + "&custom=1",
                    "https://ucloud.unipus.cn/custom-home?fixture=1"):
            with self.subTest(url=url):
                config = runtime._normalize_config({"url": url, "custom_fixture": "keep"})
                self.assertEqual(config["url"], url)
                self.assertEqual(config["custom_fixture"], "keep")

    def test_audio_bootstrap_registered_before_login_and_capabilities_are_actual(self):
        state = self.initialize()
        active = runtime._current
        self.assertEqual(active.bot.driver.scripts, [
            ("Page.addScriptToEvaluateOnNewDocument", {"source": self.core.RECORD_MIC_BOOTSTRAP_JS}),
            ("execute_script", self.core.RECORD_MIC_BOOTSTRAP_JS),
        ])
        self.assertEqual(active.bot.login_calls, 0)
        active.bot._login()
        self.assertEqual(self.bridge.events[-1], (
            "navigate", "https://example.invalid/fixture-login", (self.core.RECORD_MIC_BOOTSTRAP_JS,)))
        self.assertTrue(state["capabilities"]["recordingAutomation"])
        self.assertFalse(state["capabilities"]["localWhisper"])
        runtime._refresh_audio(active)
        state = json.loads(runtime.snapshot())
        self.assertTrue(state["capabilities"]["speechSynthesis"])
        self.assertTrue(state["capabilities"]["nativeFFmpeg"])
        self.assertFalse(state["capabilities"]["localWhisper"])
        self.audio_status["transcription"]["modelReady"] = True
        self.assertTrue(json.loads(runtime.snapshot())["capabilities"]["localWhisper"])

    def test_skip_all_never_installs_recording_shim_or_reports_install_failure(self):
        for engine in ("off", "android"):
            with self.subTest(engine=engine):
                state = self.initialize(tts_engine=engine, skip_record_mode="all")
                active = runtime._current
                self.assertEqual(active.bot.driver.scripts, [])
                self.assertEqual(self.bridge.document_scripts, [])
                self.assertFalse(state["capabilities"]["recordingAutomation"])
                self.assertFalse(any("录音注入脚本安装失败" in message for message, _ in active.controller.logs))

    def test_tts_off_keeps_reference_audio_injection_when_recording_is_enabled(self):
        state = self.initialize(tts_engine="off", skip_record_mode="off")
        self.assertEqual(self.bridge.document_scripts, [self.core.RECORD_MIC_BOOTSTRAP_JS])
        self.assertTrue(state["capabilities"]["recordingAutomation"])
        self.assertEqual(runtime._current.config["tts_engine"], "off")

    def test_recording_disable_and_reload_clear_previously_installed_scripts(self):
        self.initialize()
        old = runtime._current
        self.assertEqual(self.bridge.document_scripts, [self.core.RECORD_MIC_BOOTSTRAP_JS])
        saved = json.loads(runtime.save_config('{"tts_engine":"off","skip_record_mode":"all"}'))
        self.assertTrue(saved["restart_required"])
        self.assertTrue(json.loads(runtime.command("restart"))["ok"])
        self.assertTrue(old.bot.driver.closed)
        self.assertIn(("quit",), self.bridge.events)
        self.assertEqual(self.bridge.document_scripts, [])
        self.assertEqual(runtime._current.bot.driver.scripts, [])
        self.assertFalse(json.loads(runtime.snapshot())["capabilities"]["recordingAutomation"])
        self.assertFalse(any("录音注入脚本安装失败" in message
                             for message, _ in runtime._current.controller.logs))

    def test_audio_configuration_preserves_explicit_off_and_skip_choices(self):
        for engine, skip in (("off", "all"), ("android", "off"), ("edge", "follow_aloud")):
            config = runtime._normalize_config({"tts_engine": engine, "skip_record_mode": skip})
            self.assertEqual(config["tts_engine"], "off" if engine == "off" else "android")
            self.assertEqual(config["skip_record_mode"], skip)
        with self.assertRaises(ValueError):
            runtime._normalize_config({"skip_record_mode": "invalid"})

    def test_audio_commands_refresh_models_and_cancel_when_stopping(self):
        self.initialize()
        self.assertTrue(json.loads(runtime.command("audio_status"))["ok"])
        with patch.object(android_audio, "prepare_model", return_value={"modelReady": True}) as prepare:
            self.assertTrue(json.loads(runtime.command("prepare_audio_model"))["ok"])
            prepare.assert_called_once()
        runtime._current.controller.busy = True
        self.assertFalse(json.loads(runtime.command("prepare_audio_model"))["ok"])
        self.assertTrue(json.loads(runtime.command("stop"))["ok"])
        self.cancel.assert_called()

    def test_mark_ready_requires_real_site_and_authentication(self):
        self.initialize()
        self.assertFalse(json.loads(runtime.command("mark_ready"))["ok"])
        driver = runtime._current.bot.driver
        driver.authenticated = True
        driver.current_url = "https://example.invalid/"
        self.assertFalse(json.loads(runtime.command("mark_ready"))["ok"])
        driver.current_url = "https://ucloud.unipus.cn/home"
        self.assertFalse(json.loads(runtime.command("mark_ready"))["ok"])
        driver.render_home()
        self.assertTrue(json.loads(runtime.command("mark_ready"))["ok"])
        self.assertTrue(json.loads(runtime.snapshot())["ready"])
        self.assertTrue(runtime._current.watcher_started)

    def test_commands_forward_selection_and_do_not_accept_unknown_actions(self):
        self.initialize()
        controller = runtime._current.controller
        self.assertTrue(json.loads(runtime.command("select", '{"ids":["task-1"],"selected":false}'))["ok"])
        self.assertEqual(controller.selections[-1], (["task-1"], False))
        self.assertTrue(json.loads(runtime.command("select_mode", '{"mode":"pending"}'))["ok"])
        self.assertEqual(controller.selections[-1], ("pending", ["task-1"]))
        self.assertFalse(json.loads(runtime.command("not-a-command"))["ok"])
        self.assertFalse(json.loads(runtime.command("select", "[]"))["ok"])

    def test_study_commands_forward_options_and_respect_pending_restart(self):
        self.initialize()
        controller = runtime._current.controller
        controller.ready = True
        payload = '{"minutes":45,"auto_submit":true,"mute_media":false}'
        self.assertTrue(json.loads(runtime.command("study_start", payload))["ok"])
        self.assertEqual(controller.study_calls[-1], ("batch", 45, True, False))
        self.assertTrue(json.loads(runtime.command("study_current", payload))["ok"])
        self.assertEqual(controller.study_calls[-1], ("current", 45, True, False))
        for action, expected in (("study_resume", ("resume",)),
                                 ("study_pause", ("pause", True)),
                                 ("study_skip", ("skip",)),
                                 ("study_clear", ("clear",))):
            with self.subTest(action=action):
                result = json.loads(runtime.command(action))
                self.assertTrue(result["ok"])
                self.assertEqual(controller.study_calls[-1], expected)
        self.assertIn("study", json.loads(runtime.snapshot()))
        invalid = json.loads(runtime.command("study_start", '{"minutes":"not-a-number"}'))
        self.assertFalse(invalid["ok"])
        self.assertIn("分钟数", invalid["error"])
        self.assertTrue(json.loads(runtime.save_config('{"api_key":"changed"}'))["restart_required"])
        self.assertFalse(json.loads(runtime.command("study_start", payload))["ok"])
        self.assertFalse(json.loads(runtime.command("study_resume"))["ok"])
        self.assertEqual(controller.study_calls[-1], ("clear",))

    def test_preference_save_preserves_credentials_and_unknown_fields(self):
        self.initialize(extra_feature={"keep": True})
        result = json.loads(runtime.save_config('{"theme_mode":"dark","animations_enabled":false}'))
        self.assertTrue(result["ok"])
        self.assertFalse(result["restart_required"])
        saved = json.loads((self.private / "config.json").read_text(encoding="utf-8"))
        self.assertEqual(saved["password"], "fixture-password")
        self.assertEqual(saved["api_key"], "fixture-secret")
        self.assertEqual(saved["extra_feature"], {"keep": True})
        self.assertEqual(saved["theme_mode"], "dark")
        self.assertFalse(saved["animations_enabled"])

    def test_theme_preferences_are_normalized_and_do_not_require_restart(self):
        self.initialize()
        config = runtime._normalize_config({
            "accent_color": "green", "palette_style": "vibrant",
            "use_monet": False, "use_blur": False, "amoled_dark": True,
        })
        self.assertEqual(config["accent_color"], "green")
        self.assertEqual(config["palette_style"], "vibrant")
        self.assertFalse(config["use_monet"])
        self.assertFalse(config["use_blur"])
        self.assertTrue(config["amoled_dark"])
        self.assertEqual(runtime._normalize_config({"accent_color": "unknown", "palette_style": "bad"})["accent_color"], "blue")
        self.assertEqual(runtime._normalize_config({"palette_style": "bad"})["palette_style"], "tonalspot")
        result = json.loads(runtime.save_config(json.dumps({
            "accent_color": "green", "palette_style": "vibrant",
            "use_monet": False, "use_blur": False, "amoled_dark": True,
        })))
        self.assertTrue(result["ok"])
        self.assertFalse(result["restart_required"])

    def test_connection_change_requires_restart_and_reloads_config(self):
        self.initialize()
        old = runtime._current
        result = json.loads(runtime.save_config('{"api_key":"new-fixture-secret"}'))
        self.assertTrue(result["restart_required"])
        self.assertFalse(json.loads(runtime.command("run"))["ok"])
        self.assertEqual(old.controller.actions, [])
        result = json.loads(runtime.command("restart"))
        self.assertTrue(result["ok"])
        self.assertTrue(old.closed if hasattr(old, "closed") else old.controller.closed)
        self.assertTrue(old.bot.driver.closed)
        self.assertEqual(runtime._current.bot.config.api_key, "new-fixture-secret")
        self.assertFalse(json.loads(runtime.snapshot())["configRestartRequired"])

    def test_interrupted_write_preserves_old_config(self):
        self.initialize()
        path = self.private / "config.json"
        original = path.read_bytes()

        def fail_after_partial_write(_data, handle, **_kwargs):
            handle.write('{"username":')
            raise OSError("fixture interrupted write")

        with patch.object(runtime.json, "dump", side_effect=fail_after_partial_write):
            result = json.loads(runtime.save_config('{"theme_mode":"dark"}'))
        self.assertFalse(result["ok"])
        self.assertEqual(path.read_bytes(), original)
        self.assertEqual(list(self.private.glob(".config-*.tmp")), [])

    def test_invalid_config_is_rejected_without_overwriting_existing_file(self):
        self.initialize()
        path = self.private / "config.json"
        original = path.read_bytes()
        self.assertFalse(json.loads(runtime.save_config('{"url":"javascript:alert(1)"}'))["ok"])
        self.assertFalse(json.loads(runtime.save_config('{"score_threshold":101}'))["ok"])
        self.assertEqual(path.read_bytes(), original)

    def test_shutdown_closes_controller_and_invalidates_commands(self):
        self.initialize()
        old = runtime._current
        runtime.shutdown()
        self.assertTrue(old.stopped.is_set())
        self.assertTrue(old.bot.closed)
        self.assertTrue(old.controller.closed)
        self.cancel.assert_called()
        self.release.assert_called()
        self.assertFalse(json.loads(runtime.command("scan"))["ok"])

    def test_browser_diagnostic_is_visible_and_redacts_configured_secrets(self):
        self.initialize(token_full="fixture-token")
        controller = runtime._current.controller
        existing_logs = len(controller.logs)
        runtime.browser_diagnostic(
            "SSL warning sso.unipus.cn fixture-account fixture-password fixture-secret fixture-token")
        self.assertEqual(len(controller.logs), existing_logs + 1)
        message, level = controller.logs[-1]
        self.assertEqual(level, "warning")
        self.assertIn("sso.unipus.cn", message)
        self.assertIn("••••", message)
        for secret in ("fixture-account", "fixture-password", "fixture-secret", "fixture-token"):
            self.assertNotIn(secret, message)
        self.assertEqual(controller._error, "")
        self.assertFalse(controller.ready)

    def test_browser_diagnostic_without_live_runtime_is_a_noop(self):
        with patch.object(runtime, "_current", None):
            self.assertIsNone(runtime.browser_diagnostic("fixture before initialization"))
        self.initialize()
        active = runtime._current
        existing_logs = list(active.controller.logs)
        active.stopped.set()
        self.assertIsNone(runtime.browser_diagnostic("fixture after shutdown"))
        self.assertEqual(active.controller.logs, existing_logs)

    def test_data_directory_override_requires_an_absolute_path(self):
        path = ROOT / "unipus_helper/paths.py"
        spec = importlib.util.spec_from_file_location("_android_paths_probe", path)
        with patch.dict(os.environ, {"UNIPUS_DATA_DIR": str(self.private)}):
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            self.assertEqual(module.PROJECT_ROOT, self.private)
        with patch.dict(os.environ, {"UNIPUS_DATA_DIR": "relative-path"}):
            module = importlib.util.module_from_spec(spec)
            with self.assertRaises(ValueError):
                spec.loader.exec_module(module)


if __name__ == "__main__":
    unittest.main()
