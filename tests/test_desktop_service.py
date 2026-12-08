"""The native window's loopback bridge must enforce its token and setup flow."""

from __future__ import annotations

import json
import tempfile
import unittest
import urllib.error
import urllib.request
from pathlib import Path
from unittest.mock import patch

from unipus_helper import settings
from unipus_helper.desktop_ui import DesktopService
from unipus_helper.workbench_controller import WorkbenchController


class DesktopServiceTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="unipus-desktop-service-")
        self.addCleanup(directory.cleanup)
        config_path = patch.object(settings, "CONFIG_PATH", Path(directory.name) / "config.json")
        config_path.start()
        self.addCleanup(config_path.stop)
        self.controller = WorkbenchController()
        self.addCleanup(self.controller.close)
        self.service = DesktopService(self.controller, setup_mode=True).start()
        self.addCleanup(self.service.close)

    def request(self, path, *, payload=None, authorized=True):
        headers = {"Content-Type": "application/json"}
        if authorized:
            headers["Authorization"] = "Bearer " + self.service.token
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        request = urllib.request.Request(self.service.base_url + path, data=data, headers=headers)
        with urllib.request.urlopen(request, timeout=3) as response:
            return response.status, json.load(response)

    def test_health_requires_token_and_reports_setup_mode(self):
        with self.assertRaises(urllib.error.HTTPError) as rejected:
            self.request("/api/health", authorized=False)
        self.assertEqual(rejected.exception.code, 401)
        status, result = self.request("/api/health")
        self.assertEqual(status, 200)
        self.assertEqual(result, {"ok": True, "setupMode": True})

    def test_setup_save_rejects_blank_credentials_then_persists_valid_config(self):
        _, rejected = self.request("/api/config", payload={"data": {"username": "", "password": ""}})
        self.assertFalse(rejected["ok"])
        self.assertFalse(self.service.setup_saved.is_set())
        self.assertFalse(settings.CONFIG_PATH.exists())

        _, saved = self.request("/api/config", payload={"data": {
            "username": "test-user", "password": "test-password", "theme_mode": "dark",
        }})
        self.assertTrue(saved["ok"])
        self.assertTrue(saved["setupComplete"])
        self.assertTrue(self.service.setup_saved.is_set())
        config = settings.load_config()
        self.assertEqual(config["username"], "test-user")
        self.assertEqual(config["theme_mode"], "dark")


if __name__ == "__main__":  # pragma: no cover
    unittest.main()
