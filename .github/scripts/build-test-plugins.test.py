#!/usr/bin/env python3

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("build-test-plugins.sh").resolve()
PLUGINS = {"drasi-reaction-capture", "drasi-source-counter"}
FIXTURES = {
    "recovery_fixture", "position_policy_metadata_fixture",
    "bootstrap_coordination_metadata_fixture", "bootstrap_coordination_partial_fixture",
    "activation_credentials_fixture", "custom_query_fixture", "scheduling_fixture",
    "worker_failure_fixture", "instance_host_fixture",
}
FAKE_CARGO = r"""#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
root = pathlib.Path(os.environ["TEST_ROOT"])
with (root / "calls").open("a") as out:
    out.write(json.dumps(args) + "\n")
assert "--locked" in args
if args[0] == "metadata":
    print(json.dumps({
        "target_directory": os.environ["CARGO_TARGET_DIR"],
        "packages": [] if os.environ.get("TEST_NO_PLUGINS") else [{
            "name": name,
            "metadata": {"drasi-plugin": {"abi-version": "0.1.0", "name": "fixture"}},
        } for name in ("drasi-source-counter", "drasi-reaction-capture")] + [{
            "name": "drasi-undeclared",
            "metadata": None,
        }],
    }))
    sys.exit(0)
assert args[0] == "build"
assert all("\r" not in arg for arg in args), args
package = args[args.index("-p") + 1] if "-p" in args else None
if package is not None and package == os.environ.get("TEST_FAIL"):
    sys.exit(17)
prefix, ext = os.environ["TEST_PREFIX"], os.environ["TEST_EXT"]
profile = args[args.index("--profile") + 1] if "--profile" in args else "dev"
target = pathlib.Path(os.environ["CARGO_TARGET_DIR"])
output = target / ("debug" if profile == "dev" else profile)
# Later builds can replace plain Cargo outputs in any profile folder.
for previous in target.glob(f"*/*{ext}"):
    previous.write_text("rebuilt without plugin exports")
def artifact(name, example=False):
    if name == os.environ.get("TEST_MISSING"):
        return
    directory = output / "examples" if example else output
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{prefix}{name}.{ext}").write_text("fresh")
if "--lib" in args:
    assert profile == "test-plugins"
    assert args[args.index("--features") + 1] == package + "/dynamic-plugin"
    artifact(package.replace("-", "_"))
elif package == "drasi-host-sdk":
    assert profile == "test-host-base"
    assert "--examples" in args and "--features" not in args
    for name in ("recovery_fixture", "position_policy_metadata_fixture",
                 "bootstrap_coordination_metadata_fixture", "bootstrap_coordination_partial_fixture",
                 "activation_credentials_fixture", "custom_query_fixture", "scheduling_fixture",
                 "worker_failure_fixture"):
        artifact(name, True)
else:
    assert package is None and profile == "dev"
    assert args[args.index("--exclude") + 1] == "drasi-host-sdk" and "--workspace" in args
    assert args[args.index("--example") + 1] == "instance_host_fixture"
    assert "--features" not in args
    artifact("instance_host_fixture", True)
"""


class BuildTestPlugins(unittest.TestCase):
    def run_script(self, prefix="lib", ext="so", only=None, **extra):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        binary = root / "bin"
        binary.mkdir()
        cargo = binary / "cargo"
        cargo.write_text(FAKE_CARGO)
        cargo.chmod(0o755)
        staged = root / "custom target/debug/plugins"
        (staged / "examples").mkdir(parents=True)
        (staged / f"{prefix}drasi_source_counter.{ext}").write_text("stale")
        for fixture in ("recovery_fixture", "instance_host_fixture"):
            (staged / "examples" / f"{prefix}{fixture}.{ext}").write_text("stale")
        env = os.environ.copy()
        if ext == "dll":
            # Simulate Windows Python's CRLF stdout even on Unix runners.
            (binary / "sitecustomize.py").write_text(
                'import sys\nsys.stdout.reconfigure(newline="\\r\\n")\n'
            )
            env["PYTHONPATH"] = str(binary)
        for key in ("TEST_FAIL", "TEST_MISSING", "TEST_NO_PLUGINS"):
            env.pop(key, None)
        env.update(
            PATH=f"{binary}{os.pathsep}{env['PATH']}",
            CARGO_TARGET_DIR=str(root / "custom target"),
            TEST_ROOT=str(root), TEST_PREFIX=prefix, TEST_EXT=ext, **extra,
        )
        result = subprocess.run(
            ["bash", str(SCRIPT), *(["--only", only] if only is not None else []), prefix, ext],
            cwd=root,
            env=env, text=True, capture_output=True,
        )
        return root, result

    def test_builds_and_stages_plugins_and_fixtures_on_each_platform(self):
        for prefix, ext in (("lib", "so"), ("lib", "dylib"), ("", "dll")):
            with self.subTest(ext=ext):
                root, result = self.run_script(prefix, ext)
                self.assertEqual(result.returncode, 0, result.stderr)
                staged = root / "custom target/debug/plugins"
                expected = {
                    f"{prefix}{name.replace('-', '_')}.{ext}"
                    for name in PLUGINS
                }
                self.assertEqual({p.name for p in staged.iterdir()}, expected | {"examples"})
                self.assertEqual(
                    {p.name for p in (staged / "examples").iterdir()},
                    {f"{prefix}{name}.{ext}" for name in FIXTURES},
                )
                self.assertTrue(all(p.read_text() == "fresh" for p in staged.rglob(f"*.{ext}")))

    def test_missing_artifact_fails_instead_of_accepting_stale_staged_file(self):
        root, result = self.run_script(TEST_MISSING="drasi_source_counter")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Expected plugin not found or empty:", result.stderr)
        self.assertIn("libdrasi_source_counter.so", result.stderr)
        # The stale staged copy is neither accepted nor silently refreshed.
        staged = root / "custom target/debug/plugins/libdrasi_source_counter.so"
        self.assertEqual(staged.read_text(), "stale")

    def test_missing_fixture_fails_despite_stale_staged_copy(self):
        for fixture in ("recovery_fixture", "instance_host_fixture"):
            with self.subTest(fixture=fixture):
                root, result = self.run_script(TEST_MISSING=fixture)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Expected plugin not found or empty:", result.stderr)
                self.assertIn(f"lib{fixture}.so", result.stderr)
                staged = root / "custom target/debug/plugins/examples" / f"lib{fixture}.so"
                self.assertEqual(staged.read_text(), "stale")

    def test_cargo_failure_stops_the_build(self):
        root, result = self.run_script(TEST_FAIL="drasi-source-counter")
        self.assertEqual(result.returncode, 17)
        calls = [json.loads(line) for line in (root / "calls").read_text().splitlines()]
        self.assertEqual(len(calls), 3)

    def test_only_builds_the_named_libraries(self):
        host_sdk = FIXTURES - {"instance_host_fixture"}
        cases = {
            "drasi-reaction-capture,instance-host-fixture": (
                {"drasi-reaction-capture"}, {"instance_host_fixture"}),
            "drasi-reaction-capture": ({"drasi-reaction-capture"}, set()),
            "host-sdk-fixtures": (set(), host_sdk),
            "plugins,host-sdk-fixtures": (PLUGINS, host_sdk),
        }
        for only, (plugins, fixtures) in cases.items():
            with self.subTest(only=only):
                root, result = self.run_script(only=only)
                self.assertEqual(result.returncode, 0, result.stderr)
                staged = root / "custom target/debug/plugins"
                fresh = {p.name for p in staged.rglob("*.so") if p.read_text() == "fresh"}
                names = {name.replace("-", "_") for name in plugins} | fixtures
                self.assertEqual(fresh, {f"lib{name}.so" for name in names})

    def test_only_refuses_a_name_that_is_not_a_plugin_before_building(self):
        for only in ("drasi-reaction-capture,drasi-undeclared", ""):
            with self.subTest(only=only):
                root, result = self.run_script(only=only)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("--only", result.stderr)
                calls = [json.loads(line) for line in (root / "calls").read_text().splitlines()] \
                    if (root / "calls").exists() else []
                self.assertFalse([call for call in calls if call[0] == "build"])

    def test_empty_inventory_fails(self):
        _, result = self.run_script(TEST_NO_PLUGINS="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("No plugins found", result.stderr)


if __name__ == "__main__":
    unittest.main()
