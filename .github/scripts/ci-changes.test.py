#!/usr/bin/env python3

import importlib.util
from pathlib import Path
import re
import subprocess
import sys
import unittest


SCRIPT = Path(__file__).with_name("ci-changes.py").resolve()
ROOT = SCRIPT.parents[2]
spec = importlib.util.spec_from_file_location("ci_changes", SCRIPT)
ci_changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_changes)

ALL = {"rust": True, "macos_ffi": True}


class ClassifyTests(unittest.TestCase):
    def classify(self, *paths):
        return ci_changes.classify("pull_request", list(paths))

    def test_agentic_workflow_and_docs_changes_skip_rust(self):
        self.assertEqual({"rust": False, "macos_ffi": False}, self.classify(
            "README.md",
            "core/AGENTS.md",
            ".github/aw/actions-lock.json",
            ".github/skills/agentic-workflows/SKILL.md",
            ".github/workflows/pr-design-reviewer.md",
            ".github/workflows/pr-design-reviewer.lock.yml",
            ".github/workflows/pr-all-reviewers.yml",
            "docs/contributing/overview.png",
        ))

    def test_any_unlisted_path_runs_rust(self):
        for path in ("core/src/lib.rs", ".github/workflows/test.yml",
                     ".github/scripts/release-candidate.py", "Makefile",
                     ".github/workflows/nested/x.lock.yml", "bylaw.toml"):
            with self.subTest(path=path):
                self.assertTrue(self.classify("README.md", path)["rust"])

    def test_macos_ffi_runs_only_for_ffi_inputs(self):
        self.assertEqual({"rust": True, "macos_ffi": False},
                         self.classify("core/src/lib.rs", "lib/src/lib.rs"))
        for path in ("components/host-sdk/src/loader.rs", "Cargo.lock",
                     "components/sources/mock/src/lib.rs",
                     ".github/workflows/test-ffi.yml"):
            with self.subTest(path=path):
                self.assertEqual(ALL, self.classify(path))

    def test_non_pull_request_events_and_unprovable_lists_run_everything(self):
        self.assertEqual(ALL, ci_changes.classify("push", ["README.md"]))
        self.assertEqual(ALL, ci_changes.classify("workflow_dispatch", []))
        self.assertEqual(ALL, self.classify())
        self.assertEqual(ALL, self.classify(*["README.md"] * ci_changes.MAX_LISTED_FILES))

    def test_every_ffi_fixture_plugin_triggers_macos(self):
        script = (ROOT / ".github/scripts/build-test-plugins.sh").read_text()
        plugins = re.search(r"^plugins=\((.*?)^\)", script, re.M | re.S).group(1).split()
        self.assertTrue(plugins)
        crate_dirs = {}
        for manifest in ROOT.glob("components/**/Cargo.toml"):
            name = re.search(r'^name = "([^"]+)"', manifest.read_text(), re.M)
            if name:
                crate_dirs[name.group(1)] = manifest.parent.relative_to(ROOT).as_posix()
        for plugin in plugins:
            with self.subTest(plugin=plugin):
                self.assertIn(plugin, crate_dirs)
                self.assertTrue(ci_changes.matches_any(
                    f"{crate_dirs[plugin]}/src/lib.rs", ci_changes.MACOS_FFI_PATTERNS))

    def test_cli_writes_step_outputs(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--event", "pull_request"],
            input="docs/a.md\n\n", text=True, capture_output=True, check=True,
        )
        self.assertEqual("rust=false\nmacos_ffi=false\n", result.stdout)


if __name__ == "__main__":
    unittest.main()
