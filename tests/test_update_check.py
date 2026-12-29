"""更新检查的离线用例：不访问真实网络。"""

from __future__ import annotations

import json
import re
import threading
import unittest
from pathlib import Path

from unipus_helper import update_check


class FakeResponse:
    def __init__(self, payload):
        self._payload = payload

    def read(self, *_args):
        return self._payload

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        return False


class FakeOpener:
    """按顺序返回预设响应；异常项会被抛出。"""

    def __init__(self, responses):
        self.responses = list(responses)
        self.calls = []

    def __call__(self, url, timeout=None):
        self.calls.append((url, timeout))
        item = self.responses.pop(0)
        if isinstance(item, Exception):
            raise item
        if isinstance(item, (dict, list)):
            item = json.dumps(item)
        if isinstance(item, str):
            item = item.encode("utf-8")
        return FakeResponse(item)


class RecordingLogger:
    def __init__(self):
        self.records = []

    def debug(self, message, *args):
        self.records.append(("debug", message % args if args else message))

    def info(self, message, *args):
        self.records.append(("info", message % args if args else message))


class VersionCompareTests(unittest.TestCase):
    def test_numeric_segments_compare_correctly(self):
        self.assertGreater(update_check.compare_versions("3.9.20", "3.9.9"), 0)
        self.assertLess(update_check.compare_versions("3.9.9", "3.9.20"), 0)
        self.assertEqual(update_check.compare_versions("3.9.20", "v3.9.20"), 0)
        self.assertEqual(update_check.compare_versions("3.9", "3.9.0"), 0)
        self.assertTrue(update_check.is_newer_version("3.9.20", "3.9.9"))
        self.assertFalse(update_check.is_newer_version("3.9.9", "3.9.20"))

    def test_extract_app_version_from_source(self):
        source = 'APP_VERSION = "3.9.20"\nOTHER = 1\n'
        self.assertEqual(update_check.extract_app_version(source), "3.9.20")
        self.assertEqual(update_check.extract_app_version("APP_VERSION = '4.0.1'"), "4.0.1")
        self.assertEqual(update_check.extract_app_version("no version here"), "")


class UpdateCheckTests(unittest.TestCase):
    def test_upgrade_repository_points_to_gui_next(self):
        self.assertEqual(update_check.GITHUB_REPO, "jason195421/UnipusAI-Helper-GUI-NEXT")
        self.assertEqual(
            update_check.RELEASES_API_URL,
            "https://api.github.com/repos/jason195421/UnipusAI-Helper-GUI-NEXT/releases/latest",
        )
        self.assertEqual(
            update_check.MAIN_RAW_URL,
            "https://raw.githubusercontent.com/jason195421/UnipusAI-Helper-GUI-NEXT/main/unipus_helper/version.py",
        )

    def test_raw_fallback_reads_the_current_application_version_source(self):
        source_path = Path(__file__).resolve().parents[1] / "unipus_helper" / "version.py"
        current_version = update_check.extract_app_version(source_path.read_text(encoding="utf-8"))
        self.assertTrue(current_version)

        cargo_manifest = source_path.parents[1] / "rust" / "Cargo.toml"
        manifest_text = cargo_manifest.read_text(encoding="utf-8")
        package_section = manifest_text.split("[workspace.package]", 1)[1].split("\n[", 1)[0]
        match = re.search(r'^version\s*=\s*"([^"]+)"', package_section, re.MULTILINE)
        self.assertIsNotNone(match)
        self.assertEqual(match.group(1), current_version)

    def test_new_version_detected_from_releases(self):
        opener = FakeOpener([{"tag_name": "v3.9.21"}])
        logger = RecordingLogger()
        result = update_check.check_for_update("3.9.20", opener=opener, logger=logger)
        self.assertIsNotNone(result)
        self.assertEqual(result["version"], "3.9.21")
        self.assertEqual(result["source"], "releases")
        self.assertIn("git pull", result["message"])
        self.assertEqual(opener.calls[0][1], update_check.DEFAULT_TIMEOUT)
        self.assertTrue(any(level == "info" for level, _ in logger.records))

    def test_same_version_is_not_an_update(self):
        opener = FakeOpener([{"tag_name": "v3.9.20"}])
        result = update_check.check_for_update("3.9.20", opener=opener)
        self.assertIsNone(result)

    def test_userscript_release_uses_desktop_main_version(self):
        opener = FakeOpener([{"tag_name": "userscript-v0.1.3"}, 'APP_VERSION = "3.9.20"'])
        result = update_check.check_for_update("3.9.19", opener=opener)
        self.assertEqual((result["source"], result["version"]), ("main", "3.9.20"))

    def test_falls_back_to_main_raw_when_releases_fail(self):
        source = 'APP_VERSION = "3.9.21"\n'
        opener = FakeOpener([RuntimeError("no releases"), source])
        result = update_check.check_for_update("3.9.20", opener=opener)
        self.assertIsNotNone(result)
        self.assertEqual(result["version"], "3.9.21")
        self.assertEqual(result["source"], "main")
        self.assertEqual([call[0] for call in opener.calls],
                         [update_check.RELEASES_API_URL, update_check.MAIN_RAW_URL])

    def test_remote_parse_failure_is_silent(self):
        opener = FakeOpener([RuntimeError("404"), "print('no version')"])
        logger = RecordingLogger()
        result = update_check.check_for_update("3.9.20", opener=opener, logger=logger)
        self.assertIsNone(result)
        self.assertTrue(any(level == "debug" for level, _ in logger.records))

    def test_empty_body_reports_temporarily_unavailable(self):
        opener = FakeOpener(["", ""])
        logger = RecordingLogger()
        result = update_check.check_for_update("3.9.20", opener=opener, logger=logger)
        self.assertIsNone(result)
        self.assertTrue(any(update_check.UNAVAILABLE_MESSAGE in message
                            for _, message in logger.records))

    def test_malformed_json_reports_temporarily_unavailable(self):
        opener = FakeOpener([b"{not-json", ""])
        logger = RecordingLogger()
        result = update_check.check_for_update("3.9.20", opener=opener, logger=logger)
        self.assertIsNone(result)
        self.assertTrue(any(update_check.UNAVAILABLE_MESSAGE in message
                            for _, message in logger.records))

    def test_timeout_is_silent(self):
        opener = FakeOpener([TimeoutError("timed out"), TimeoutError("timed out")])
        logger = RecordingLogger()
        result = update_check.check_for_update("3.9.20", opener=opener, timeout=5, logger=logger)
        self.assertIsNone(result)
        self.assertEqual(opener.calls[0][1], 5)
        self.assertTrue(any(level == "debug" for level, _ in logger.records))

    def test_disabled_sends_no_request(self):
        opener = FakeOpener([{"tag_name": "v9.9.9"}])
        logger = RecordingLogger()
        self.assertIsNone(update_check.check_for_update("3.9.20", enabled=False,
                                                        opener=opener, logger=logger))
        thread = update_check.start_update_check("3.9.20", enabled=False, opener=opener,
                                                 logger=logger, on_result=lambda _r: None)
        self.assertIsNone(thread)
        self.assertEqual(opener.calls, [])

    def test_background_check_notifies_once(self):
        opener = FakeOpener([{"tag_name": "v3.9.21"}])
        received = []
        done = threading.Event()

        def on_result(result):
            received.append(result)
            done.set()

        thread = update_check.start_update_check("3.9.20", opener=opener, on_result=on_result)
        self.assertIsNotNone(thread)
        self.assertTrue(done.wait(3), "后台更新检查未在预期时间内完成")
        self.assertEqual(len(received), 1)
        self.assertEqual(received[0]["version"], "3.9.21")


if __name__ == "__main__":  # pragma: no cover
    unittest.main()
