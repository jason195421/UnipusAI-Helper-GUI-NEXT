"""Offline syntax and native desktop project checks."""

from __future__ import annotations

import py_compile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

from unipus_helper.paths import PROJECT_ROOT


class SyntaxAndWinUiSmokeTests(unittest.TestCase):
    def test_all_python_sources_compile_cleanly(self):
        root = Path(PROJECT_ROOT)
        targets = [root / "UnipusAI_Helper.py"]
        targets.extend(sorted((root / "unipus_helper").glob("*.py")))
        targets.extend(sorted((root / "tests").glob("*.py")))
        targets.extend(sorted(root.glob("test_*.py")))

        self.assertGreater(len(targets), 1)
        for path in targets:
            with self.subTest(file=path.relative_to(root).as_posix()):
                py_compile.compile(str(path), doraise=True)

    def test_winui_project_is_unpacked_and_self_contained(self):
        project = Path(PROJECT_ROOT) / "winui" / "UnipusAI.Helper" / "UnipusAI.Helper.csproj"
        self.assertTrue(project.is_file(), str(project))
        root = ET.parse(project).getroot()
        values = {element.tag: (element.text or "").strip() for element in root.iter()}
        self.assertEqual(values.get("WindowsPackageType"), "None")
        self.assertEqual(values.get("WindowsAppSDKSelfContained"), "true")

    def test_winui_resource_index_is_included_in_publish_output(self):
        project = Path(PROJECT_ROOT) / "winui" / "UnipusAI.Helper" / "UnipusAI.Helper.csproj"
        content = project.read_text(encoding="utf-8")
        self.assertIn("IncludeWinUIResourceIndex", content)
        self.assertIn("$(AssemblyName).pri", content)
        self.assertIn("CopyToPublishDirectory", content)


if __name__ == "__main__":  # pragma: no cover
    unittest.main()
