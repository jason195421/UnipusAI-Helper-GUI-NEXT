"""Focused, offline regression checks for the upstream merge adaptations."""
from __future__ import annotations

import ast
import builtins
import copy
import importlib
import inspect
import os
from pathlib import Path
import queue
import sys
import threading
import types
import unittest
from unittest.mock import Mock, patch


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))


class UpstreamMergeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = (ROOT / "UnipusAI_Helper.py").read_text(encoding="utf-8-sig")
        cls.app_tree = ast.parse(source)

    def app_functions(self, *names):
        functions = [copy.deepcopy(node) for node in ast.walk(self.app_tree)
                     if isinstance(node, ast.FunctionDef) and node.name in names]
        self.assertEqual(len(functions), len(names))
        for function in functions:
            function.decorator_list = []
        namespace = {"os": os}
        code = ast.fix_missing_locations(ast.Module(body=functions, type_ignores=[]))
        exec(compile(code, "UnipusAI_Helper.py", "exec"), namespace)
        return namespace

    def test_android_lazy_loader_binds_no_such_window(self):
        namespace = self.app_functions("_load_runtime_dependencies")

        from unipus_helper import android_selenium

        with patch.dict(os.environ, {"UNIPUS_ANDROID": "1"}):
            namespace["_load_runtime_dependencies"]()
        self.assertIs(namespace["NoSuchWindowException"], android_selenium.NoSuchWindowException)

    def test_android_window_error_predicates_preserve_surviving_windows(self):
        namespace = self.app_functions(
            "_load_runtime_dependencies", "_is_window_closed_error", "_is_session_dead")
        with patch.dict(os.environ, {"UNIPUS_ANDROID": "1"}):
            namespace["_load_runtime_dependencies"]()
        closed = namespace["NoSuchWindowException"]("closed fixture")
        self.assertTrue(namespace["_is_window_closed_error"](closed))
        self.assertFalse(namespace["_is_window_closed_error"](ValueError("ordinary fixture")))

        watcher = types.SimpleNamespace(driver=types.SimpleNamespace(window_handles=["live"]))
        self.assertFalse(namespace["_is_session_dead"](watcher, closed))
        watcher.driver.window_handles = []
        self.assertTrue(namespace["_is_session_dead"](watcher, closed))

    def test_course_catalog_import_does_not_load_desktop_selenium(self):
        name = "unipus_helper.course_catalog"
        previous = sys.modules.pop(name, None)
        original_import = builtins.__import__

        def reject_selenium(module, *args, **kwargs):
            if module == "selenium" or module.startswith("selenium."):
                raise AssertionError("Android course catalog import reached desktop Selenium")
            return original_import(module, *args, **kwargs)

        try:
            with patch.dict(os.environ, {"UNIPUS_ANDROID": "1"}), \
                    patch("builtins.__import__", side_effect=reject_selenium):
                imported = importlib.import_module(name)
            self.assertTrue(callable(imported.select_course_unit))
        finally:
            sys.modules.pop(name, None)
            if previous is not None:
                sys.modules[name] = previous

    def test_select_unit_waits_for_pending_status_and_uses_android_cancellation(self):
        from unipus_helper import android_selenium
        from unipus_helper import course_catalog

        self.assertIn("settle_timeout", inspect.signature(
            course_catalog.select_course_unit).parameters)
        stop = threading.Event()

        class Driver:
            state_calls = 0

            def execute_script(self, script, *args):
                if "const tab = arguments[0]" in script:
                    self.state_calls += 1
                    if self.state_calls == 1:
                        return {"active": False, "ready": True, "linked": False,
                                "signature": "before", "pendingStatus": False}
                    stop.set()
                    return {"active": True, "ready": True, "linked": False,
                            "signature": "after", "pendingStatus": True}
                return None

            def find_elements(self, *args):
                return []

        class ImmediateWait:
            def __init__(self, driver, timeout):
                self.driver = driver

            def until(self, predicate):
                if not predicate(self.driver):
                    raise AssertionError("The unit must become ready before status settling")

        with patch.dict(os.environ, {"UNIPUS_ANDROID": "1"}), \
                patch.object(android_selenium, "WebDriverWait", ImmediateWait):
            with self.assertRaisesRegex(android_selenium.TimeoutException, "单元切换已停止"):
                course_catalog.select_course_unit(
                    Driver(), object(), stop_requested=stop, settle_timeout=1.0)

    def test_visible_status_wait_raises_android_timeout_on_cancel(self):
        from unipus_helper import android_selenium
        from unipus_helper.course_catalog import CourseCatalogMixin

        stop = threading.Event()
        stop.set()

        class Driver:
            def execute_script(self, script):
                raise AssertionError("A pre-cancelled wait must not query the driver")

        instance = object.__new__(CourseCatalogMixin)
        instance.driver = Driver()
        with patch.dict(os.environ, {"UNIPUS_ANDROID": "1"}):
            with self.assertRaisesRegex(android_selenium.TimeoutException, "扫描已停止"):
                instance._wait_visible_statuses_settled(stop_requested=stop)

    def test_directory_scan_returns_cleanly_when_cancelled_during_load(self):
        from unipus_helper import android_selenium
        from unipus_helper.course_catalog import CourseCatalogMixin

        stop = threading.Event()
        stop.set()

        class Solver:
            @staticmethod
            def _is_publish_page():
                return False

        class Wait:
            def __init__(self, driver, timeout):
                pass

            @staticmethod
            def until(predicate):
                raise android_selenium.TimeoutException("cancelled fixture")

        class Driver:
            current_url = "https://ucloud.unipus.cn/home"

        instance = object.__new__(CourseCatalogMixin)
        instance.solver = Solver()
        instance.driver = Driver()
        instance._stop_requested = stop
        instance.WebDriverWait = Wait
        instance.EC = types.SimpleNamespace(
            presence_of_element_located=lambda locator: locator)
        instance.By = android_selenium.By
        instance.gui_log_queue = queue.Queue()
        instance.logger = None
        with patch.dict(os.environ, {"UNIPUS_ANDROID": "1"}):
            self.assertEqual(instance._scan_course_directory(), [])
        self.assertIn("课程目录扫描已停止", instance.gui_log_queue.get_nowait())

    def test_stopped_workbench_scan_preserves_existing_tasks_without_error(self):
        from unipus_helper.workbench_controller import WorkbenchController

        controller = object.__new__(WorkbenchController)
        controller._stop_requested = threading.Event()
        controller._stop_requested.set()
        controller._closed = threading.Event()
        controller._lock = threading.RLock()
        controller._operation = "scan"
        controller._error = ""
        controller._tasks = [{"id": "keep-existing"}]
        controller._selected = {"keep-existing"}
        controller.solver = types.SimpleNamespace(_should_stop=lambda: False)
        controller.scan_tasks = Mock(return_value=[])
        controller._add_log = Mock()
        controller._run_operation("scan")
        self.assertEqual(controller._status, "已停止")
        self.assertEqual(controller._error, "")
        self.assertIsNone(controller._operation)
        self.assertEqual(controller._tasks, [{"id": "keep-existing"}])
        self.assertEqual(controller._selected, {"keep-existing"})
        controller._add_log.assert_called_once_with("扫描已停止。", "warning")

    def test_grading_aggregate_preserves_ambiguity_and_infers_completed_status(self):
        from unipus_helper.task_grading import assign_task_records, build_record_index

        children = [
            {"role": "task", "name": "Part A", "scoreTaskFlag": True,
             "score": 40, "taskQuesTotalScore": 1, "finishProgress": 100},
            {"role": "task", "name": "Part B", "scoreTaskFlag": True,
             "score": 100, "taskQuesTotalScore": 3, "finishProgress": 100},
        ]
        unit = {"unit_id": "u1", "tree": [{
            "role": "unit", "nodeId": "u1", "children": [{
                "role": "section", "name": "Section", "children": [{
                    "role": "node", "name": "Review", "children": children,
                }],
            }],
        }]}
        records = build_record_index([unit])
        record = records[("u1", ("section",), "review")]
        self.assertEqual(record, {"scored": True, "score": 85.0, "progress": 100})

        tasks = [{"_unit_id": "u1", "section": "Section", "l1_title": "Review",
                  "status": "unknown", "status_text": "locked"}]
        assign_task_records(tasks, records)
        self.assertEqual((tasks[0]["status"], tasks[0]["status_text"]), ("done", "已完成"))

        duplicate = {"unit_id": "u1", "tree": [{
            "role": "unit", "nodeId": "u1", "children": [{
                "role": "section", "name": "Section", "children": [
                    {"role": "node", "name": "Review", "children": children},
                    {"role": "node", "name": "Review", "children": children},
                ],
            }],
        }]}
        self.assertIsNone(build_record_index([duplicate])[("u1", ("section",), "review")])


if __name__ == "__main__":
    unittest.main(verbosity=2)
