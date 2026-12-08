"""Regression checks for settings persistence, using temporary config files.

Run with: python scripts/verify_appearance_settings.py -v
"""
from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from unipus_helper import settings


FIXTURE = {
    "username": "appearance-test-account",
    "password": "fixture-password-only",
    "api_key": "fixture-api-key-only",
    "base_url": "https://example.invalid/v1",
    "model": "fixture-model",
}


class AppearanceSettingsTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="unipus-appearance-test-")
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "config.json"
        config_path = patch.object(settings, "CONFIG_PATH", self.path)
        config_path.start()
        self.addCleanup(config_path.stop)

    def write_fixture(self, **preferences):
        self.path.write_text(json.dumps(dict(FIXTURE, **preferences)), encoding="utf-8")
        return self.path.read_bytes()

    def assert_credentials(self, config):
        for key, value in FIXTURE.items():
            self.assertEqual(config[key], value, key)

    def test_missing_config_uses_defaults_without_creating_a_file(self):
        config = settings.load_config()
        self.assertEqual(config["theme_mode"], "system")
        self.assertIs(config["animations_enabled"], True)
        self.assertFalse(self.path.exists())

    def test_old_config_gets_appearance_defaults_and_keeps_credentials(self):
        self.write_fixture()
        config = settings.load_config()
        self.assertEqual(config["theme_mode"], "system")
        self.assertIs(config["animations_enabled"], True)
        self.assert_credentials(config)

    def test_appearance_values_are_normalized(self):
        for value in (None, "", "sepia", 123, [], {}):
            with self.subTest(theme_mode=value):
                self.assertEqual(settings.appearance_preferences({"theme_mode": value})["theme_mode"], "system")
        for value in (False, 0, "false", "FALSE", "off", "0", "no", " off "):
            with self.subTest(animations_enabled=value):
                self.assertIs(settings.appearance_preferences({"animations_enabled": value})["animations_enabled"], False)

    def test_full_config_round_trip_preserves_preferences_and_credentials(self):
        self.assertTrue(settings.save_config(dict(FIXTURE, theme_mode=" DARK ", animations_enabled="off")))
        config = settings.load_config()
        self.assertEqual(config["theme_mode"], "dark")
        self.assertIs(config["animations_enabled"], False)
        self.assert_credentials(config)
        on_disk = json.loads(self.path.read_text(encoding="utf-8"))
        self.assertEqual(on_disk["theme_mode"], "dark")
        self.assertIs(on_disk["animations_enabled"], False)

    def test_save_preserves_existing_unrelated_options(self):
        self.write_fixture(update_check=False, custom_option="keep-me")
        settings.save_config(dict(FIXTURE, theme_mode="dark"))
        config = settings.load_config()
        self.assertIs(config["update_check"], False)
        self.assertEqual(config["custom_option"], "keep-me")

    def test_invalid_save_leaves_existing_config_unchanged(self):
        original = self.write_fixture(theme_mode="light")
        with self.assertRaises(ValueError):
            settings.save_config(dict(FIXTURE, theme_mode="dark", score_threshold=101))
        self.assertEqual(self.path.read_bytes(), original)

    def test_interrupted_write_preserves_existing_config_and_removes_temp_file(self):
        original = self.write_fixture(theme_mode="light")

        def interrupted_dump(_data, handle, **_kwargs):
            handle.write('{"username":')
            handle.flush()
            raise OSError("fixture interrupted write")

        with patch.object(settings.json, "dump", side_effect=interrupted_dump):
            with self.assertRaisesRegex(OSError, "interrupted write"):
                settings.save_config(dict(FIXTURE, theme_mode="dark"))
        self.assertEqual(self.path.read_bytes(), original)
        self.assertEqual(list(self.path.parent.glob(".config-*.tmp")), [])

    def test_replace_failure_preserves_existing_config_and_removes_temp_file(self):
        original = self.write_fixture(theme_mode="light")
        with patch.object(settings.os, "replace", side_effect=PermissionError("fixture replace denied")):
            with self.assertRaisesRegex(PermissionError, "replace denied"):
                settings.save_config(dict(FIXTURE, theme_mode="dark"))
        self.assertEqual(self.path.read_bytes(), original)
        self.assertEqual(list(self.path.parent.glob(".config-*.tmp")), [])


if __name__ == "__main__":
    unittest.main()
