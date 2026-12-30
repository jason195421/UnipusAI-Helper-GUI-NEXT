from __future__ import annotations

import unittest
from types import SimpleNamespace

from unipus_helper import rust_backend as rust


class RustBackendIntegrationTests(unittest.TestCase):
    def test_desktop_configuration_and_answer_helpers_use_rust(self):
        self.assertEqual(rust.parse_target_accuracy("80-90"), (80.0, 90.0, "80-90"))
        self.assertEqual(rust.normalize_browser("Google Chrome"), "chrome")
        self.assertEqual(rust.normalize_skip_record_mode(True), "all")
        self.assertEqual(rust.normalize_true_false("不正确"), "F")
        self.assertEqual(
            rust.format_numbered(["suggested playlist", " 60%", "   ", None, "umbrella term"]),
            "1.suggested playlist 2. 60% 5.umbrella term",
        )
        self.assertEqual(
            rust.keyword_positions(
                "Product innovation matters. Education quality supports people.",
                ["Product innovation", "Education quality"],
            ),
            [0, 1],
        )

    def test_record_question_is_converted_to_rust_wire_model(self):
        question = SimpleNamespace(
            number=1,
            text="Read aloud",
            q_type=SimpleNamespace(name="ORAL_ALOUD"),
            options=[],
            inputs=[],
            banked_options=[],
            banked_blanks=[],
            record_items=[],
            link_items=[],
            needs_upload=False,
            blank_count=0,
            directions="",
            is_evaluation=False,
            question_id="",
            group_key="",
            speaking_intent=None,
            recording_limit_seconds=None,
        )
        self.assertTrue(rust.is_record_question(question))
        self.assertTrue(rust.is_follow_aloud_question(question))
        self.assertTrue(rust.should_skip_record_question(question, "follow_aloud"))
        self.assertTrue(rust.should_skip_publish_group_fast("vocabulary_group", "follow_aloud"))
        self.assertIsNone(rust.should_skip_publish_group_fast("free_answer", "follow_aloud"))

    def test_course_record_indexes_and_task_enrichment_use_rust(self):
        from unipus_helper.task_grading import READ_GRADING_JS

        self.assertEqual(rust.read_grading_js(), READ_GRADING_JS)
        units = [{
            "unit_id": "U1",
            "tree": [{
                "nodeId": "U1",
                "role": "unit",
                "name": "Unit 1",
                "children": [{
                    "nodeId": "chapter",
                    "role": "section",
                    "name": "Chapter",
                    "children": [{
                        "nodeId": "task-container",
                        "role": "node",
                        "name": "Quiz",
                        "children": [{
                            "nodeId": "leaf-1",
                            "tabType": "text",
                            "name": "Quiz item",
                            "finishProgress": 75,
                            "scoreTaskFlag": True,
                            "score": 88.5,
                        }],
                    }],
                }],
            }],
        }]
        key = ("U1", ("chapter",), "quiz")
        records = rust.build_record_index(units)
        leaves = rust.build_leaf_index(units)
        self.assertEqual(records[key]["score"], 88.5)
        self.assertEqual(leaves[key][0]["nodeId"], "leaf-1")

        tasks = [{
            "_unit_id": "U1",
            "section": "Chapter",
            "l1_title": "Quiz",
            "status": "unknown",
            "status_text": "loading...",
        }]
        rust.assign_task_records(tasks, records)
        rust.attach_task_leaves(tasks, leaves)
        self.assertEqual(tasks[0]["is_scored"], True)
        self.assertEqual(tasks[0]["score"], 88.5)
        self.assertEqual(tasks[0]["progress"], 75)
        self.assertEqual(tasks[0]["_leaf_nodes"][0]["nodeId"], "leaf-1")
        self.assertEqual(rust.row_status_text("done"), "已完成")
        self.assertEqual(rust.score_text(88.0), "88")
        self.assertTrue(rust.selectable_task({"is_scored": False}, exclude_ungraded=False))
        self.assertFalse(rust.selectable_task({"is_scored": False}, exclude_ungraded=True))

    def test_accuracy_controller_state_is_owned_by_rust_sidecar(self):
        controller = rust.AccuracyController(100.0, 100.0)
        self.assertFalse(controller.enabled)
        values, changed = controller.apply_to_blank_list(["alpha", "beta"])
        self.assertEqual(values, ["alpha", "beta"])
        self.assertEqual(changed, 0)
        question = SimpleNamespace(
            number=1,
            text="Choose one",
            q_type=SimpleNamespace(name="SINGLE_CHOICE"),
            options=[{"letter": "A", "text": "alpha", "is_selected": False}],
            inputs=[],
            banked_options=[],
            banked_blanks=[],
            record_items=[],
            link_items=[],
            needs_upload=False,
            blank_count=0,
            directions="",
            is_evaluation=False,
            question_id="",
            group_key="",
            speaking_intent=None,
            recording_limit_seconds=None,
        )
        values, changed = controller.apply_to_items([(question, "A")])
        self.assertEqual(values, ["A"])
        self.assertEqual(changed, 0)
        controller.reset()


if __name__ == "__main__":
    unittest.main()
