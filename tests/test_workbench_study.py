from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

from unipus_helper.workbench_controller import WorkbenchController


class _CurrentPageDriver:
    def __init__(self, url="https://ucontent.unipus.cn/course/task-1"):
        self.current_url = url

    def execute_script(self, script, *args):
        return [self.current_url, "题目一"]


class WorkbenchCurrentStudyTests(unittest.TestCase):
    def setUp(self):
        self.driver = _CurrentPageDriver()
        self.solver = SimpleNamespace(
            driver=self.driver,
            processed_hashes=set(),
            request_stop=MagicMock(),
            _task_page_has_marker=lambda _name="": True,
            solve_current_page=MagicMock(return_value=True),
        )
        self.controller = WorkbenchController(driver=self.driver, solver=self.solver)
        self.controller._ready = True
        self.addCleanup(self.controller.close)

    def test_batch_study_filters_elective_tasks_when_required_tasks_are_selected(self):
        self.controller._tasks = [
            {"id": "required", "is_compulsory": True, "l1_title": "必修任务",
             "display": "必修任务", "_directory_url": "/resource-detail/course"},
            {"id": "elective", "is_compulsory": False, "l1_title": "选修任务",
             "display": "选修任务", "_directory_url": "/resource-detail/course"},
        ]
        self.controller._selected = {"required", "elective"}

        with patch.object(self.controller, "start_action", return_value={"ok": True}):
            result = self.controller.create_study_plan(45)

        self.assertTrue(result["ok"])
        plan = self.controller._study_plan
        self.assertTrue(plan["segments"])
        self.assertEqual({segment["title"] for segment in plan["segments"]}, {"必修任务"})
        self.assertEqual(plan["skipped_elective_count"], 1)
        self.assertIn("跳过 1 项非必修", plan["warning"])

    def test_batch_study_keeps_all_elective_tasks_and_warns(self):
        self.controller._tasks = [
            {"id": "elective", "is_compulsory": False, "l1_title": "选修任务",
             "display": "选修任务", "_directory_url": "/resource-detail/course"},
        ]
        self.controller._selected = {"elective"}

        with patch.object(self.controller, "start_action", return_value={"ok": True}):
            result = self.controller.create_study_plan(45)

        self.assertTrue(result["ok"])
        plan = self.controller._study_plan
        self.assertTrue(plan["segments"])
        self.assertEqual({segment["title"] for segment in plan["segments"]}, {"选修任务"})
        self.assertTrue(plan["all_elective"])
        self.assertIn("可能不计入学习时长", plan["warning"])
        self.assertEqual(self.controller._study_snapshot()["warning"], plan["warning"])

    def test_current_page_plan_records_page_and_submit_option(self):
        with patch.object(self.controller, "start_action", return_value={"ok": True}):
            result = self.controller.create_current_study_plan(
                7, auto_submit=True, mute_media=False)

        self.assertTrue(result["ok"])
        plan = self.controller._study_plan
        self.assertEqual(plan["kind"], "current")
        self.assertEqual(plan["current_url"], self.driver.current_url)
        self.assertTrue(plan["auto_submit"])
        self.assertFalse(plan["mute_media"])
        self.assertEqual(plan["segments"][0]["target_ms"], 7 * 60_000)

    def test_resume_requires_the_original_current_page(self):
        self.controller._study_plan = {
            "kind": "current", "current_url": self.driver.current_url,
            "current_title": "题目一", "total_ms": 60_000, "current_index": 0,
            "segments": [{"task_key": "__current_page__", "title": "题目一",
                          "target_ms": 60_000, "elapsed_ms": 0}],
        }
        self.driver.current_url += "/another"

        self.assertTrue(self.controller._study_snapshot()["canResume"])
        self.assertFalse(self.controller.resume_study()["ok"])
        with self.assertRaisesRegex(RuntimeError, "切回原题页"):
            self.controller._run_study_plan()
        self.solver.solve_current_page.assert_not_called()

    def test_current_page_plan_restores_after_restart(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            self.controller._study_state_path = Path(temp_dir) / "study_session.json"
            self.controller._study_plan = {
                "version": 1, "kind": "current", "minutes": 1,
                "total_ms": 60_000, "auto_submit": True, "mute_media": True,
                "current_url": self.driver.current_url, "current_title": "题目一",
                "current_index": 0,
                "segments": [{"task_key": "__current_page__", "title": "题目一",
                              "target_ms": 60_000, "elapsed_ms": 60_000,
                              "submit_state": "pending"}],
            }
            self.controller._persist_study_plan()
            restored = WorkbenchController(
                driver=self.driver, solver=self.solver,
                app_globals={"PROJECT_ROOT": temp_dir})
            self.addCleanup(restored.close)
            restored._ready = True

            self.assertEqual(restored._study_plan["kind"], "current")
            self.assertEqual(restored._study_plan["current_url"], self.driver.current_url)
            self.assertEqual(restored._study_plan["segments"][0]["submit_state"], "pending")
            self.assertTrue(restored._study_snapshot()["canResume"])

    def test_pending_current_page_submission_resumes_without_recounting_time(self):
        self.controller._study_plan = {
            "kind": "current", "current_url": self.driver.current_url,
            "current_title": "题目一", "total_ms": 60_000,
            "auto_submit": True, "mute_media": False, "current_index": 0,
            "segments": [{"task_key": "__current_page__", "title": "题目一",
                          "target_ms": 60_000, "elapsed_ms": 60_000,
                          "submit_state": "pending"}],
        }
        with patch.object(self.controller, "_wait_study_page_ready", return_value=True), \
                patch.object(self.controller, "_study_resume_media"), \
                patch.object(self.controller, "_set_study_media_muted"):
            self.controller._run_study_plan()

        self.solver.solve_current_page.assert_called_once_with()
        self.assertEqual(self.controller._study_plan["current_index"], 1)
        self.assertEqual(self.controller._study_plan["segments"][0]["submit_state"], "done")

    def test_unconfirmed_current_page_submission_stays_pending(self):
        self.solver.solve_current_page.return_value = False
        self.controller._study_plan = {
            "kind": "current", "current_url": self.driver.current_url,
            "current_title": "题目一", "total_ms": 60_000,
            "auto_submit": True, "mute_media": False, "current_index": 0,
            "segments": [{"task_key": "__current_page__", "title": "题目一",
                          "target_ms": 60_000, "elapsed_ms": 60_000,
                          "submit_state": "pending"}],
        }
        with patch.object(self.controller, "_wait_study_page_ready", return_value=True), \
                patch.object(self.controller, "_study_resume_media"), \
                patch.object(self.controller, "_set_study_media_muted"):
            with self.assertRaisesRegex(RuntimeError, "未确认"):
                self.controller._run_study_plan()

        self.assertEqual(self.controller._study_plan["current_index"], 0)
        self.assertEqual(self.controller._study_plan["segments"][0]["submit_state"], "pending")
        self.assertTrue(self.controller._study_paused)


if __name__ == "__main__":  # pragma: no cover
    unittest.main()
