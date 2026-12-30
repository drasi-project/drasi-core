# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

import hashlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import install_protoc


def fixture_archive(compiler="protoc", extra=()):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        archive.writestr(f"bin/{compiler}", b"compiler fixture")
        archive.writestr("include/google/protobuf/descriptor.proto", b"fixture")
        for name, content in extra:
            archive.writestr(name, content)
    return data.getvalue()


class ProtocInstallerTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.destination = self.root / "installed"

    def install_fixture(self, data, system="Linux", version=None):
        checksum = hashlib.sha256(data).hexdigest()
        result = subprocess.CompletedProcess(
            [], 0, stdout=version or f"libprotoc {install_protoc.VERSION}\n"
        )
        with (
            patch.object(install_protoc.platform, "system", return_value=system),
            patch.object(install_protoc, "archive_for", return_value=("fixture.zip", checksum)),
            patch.object(install_protoc, "download_archive", return_value=data),
            patch.object(install_protoc.subprocess, "run", return_value=result) as run,
        ):
            binary = install_protoc.install_protoc(self.destination)
            run.assert_called_once_with(
                [str(binary), "--version"],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )
        return binary

    def test_platform_selection_and_pinned_checksums(self):
        cases = [
            ("Linux", "x86_64", "linux-x86_64"),
            ("Linux", "aarch64", "linux-aarch_64"),
            ("Darwin", "arm64", "osx-aarch_64"),
            ("Darwin", "x86_64", "osx-x86_64"),
            ("Windows", "AMD64", "win64"),
        ]
        for system, machine, suffix in cases:
            with self.subTest(system=system, machine=machine):
                asset, checksum = install_protoc.archive_for(system, machine)
                self.assertEqual(asset, f"protoc-{install_protoc.VERSION}-{suffix}.zip")
                self.assertRegex(checksum, r"^[0-9a-f]{64}$")

    def test_unsupported_platform_is_not_guessed(self):
        for system, machine in [("Windows", "ARM64"), ("Linux", "s390x"), ("Plan9", "amd64")]:
            with self.subTest(system=system, machine=machine):
                with self.assertRaisesRegex(ValueError, "Unsupported protoc platform"):
                    install_protoc.archive_for(system, machine)

    def test_installs_compiler_and_includes(self):
        binary = self.install_fixture(fixture_archive())
        self.assertEqual(binary, self.destination.resolve() / "bin" / "protoc")
        self.assertTrue((binary.parent.parent / "include/google/protobuf/descriptor.proto").is_file())
        if install_protoc.platform.system() != "Windows":
            self.assertTrue(binary.stat().st_mode & stat.S_IXUSR)

    def test_windows_uses_exe(self):
        binary = self.install_fixture(fixture_archive("protoc.exe"), system="Windows")
        self.assertEqual(binary.name, "protoc.exe")

    def test_hash_mismatch_does_not_extract_or_execute(self):
        with (
            patch.object(install_protoc, "archive_for", return_value=("fixture.zip", "0" * 64)),
            patch.object(install_protoc, "download_archive", return_value=fixture_archive()),
            patch.object(install_protoc.subprocess, "run") as run,
        ):
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                install_protoc.install_protoc(self.destination)
        self.assertFalse(self.destination.exists())
        run.assert_not_called()

    def test_existing_destination_is_preserved(self):
        self.destination.mkdir()
        sentinel = self.destination / "keep"
        sentinel.write_text("existing data")
        with patch.object(install_protoc, "download_archive") as download:
            with self.assertRaises(FileExistsError):
                install_protoc.install_protoc(self.destination)
        download.assert_not_called()
        self.assertEqual(sentinel.read_text(), "existing data")

    def test_wrong_version_removes_only_the_new_installation(self):
        sentinel = self.root / "keep"
        sentinel.write_text("existing data")
        with self.assertRaisesRegex(ValueError, "Unexpected protoc version"):
            self.install_fixture(fixture_archive(), version="libprotoc 0.1")
        self.assertFalse(self.destination.exists())
        self.assertEqual(sentinel.read_text(), "existing data")

    def test_unsafe_archive_paths_are_rejected(self):
        for path in ["../escape", "/absolute", "C:/escape", "dir\\escape"]:
            with self.subTest(path=path):
                # ZipInfo(name) converts the host separator, which would drop the
                # backslash on Windows; assign the raw archive name instead.
                entry = zipfile.ZipInfo()
                entry.filename = path
                with self.assertRaisesRegex(ValueError, "Unsafe protoc archive entry"):
                    self.install_fixture(fixture_archive(extra=[(entry, b"unsafe")]))
                self.assertFalse(self.destination.exists())
        self.assertFalse((self.root / "escape").exists())

    def test_archive_symlinks_are_rejected(self):
        link = zipfile.ZipInfo("link")
        link.create_system = 3
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        with self.assertRaisesRegex(ValueError, "Unsafe protoc archive entry"):
            self.install_fixture(fixture_archive(extra=[(link, b"/outside")]))
        self.assertFalse(self.destination.exists())

    def test_missing_compiler_is_not_a_successful_installation(self):
        with self.assertRaisesRegex(ValueError, "missing its compiler"):
            self.install_fixture(fixture_archive(compiler="wrong"))
        self.assertFalse(self.destination.exists())

    def test_environment_uses_the_verified_absolute_paths(self):
        binary = self.install_fixture(fixture_archive())
        env_file, path_file = self.root / "env", self.root / "path"
        install_protoc.publish_environment(binary, env_file, path_file)
        self.assertEqual(
            env_file.read_text(),
            f"PROTOC={binary}\nPROTOC_INCLUDE={binary.parent.parent / 'include'}\n",
        )
        self.assertEqual(path_file.read_text(), f"{binary.parent}\n")


# The build containers' installer, run with stand-ins for the commands it uses.
CONTAINER_SCRIPT = Path(__file__).parent / "scripts" / "install-protoc.sh"
# Its pins must be this installer's, so CI and release builds use one compiler.
CONTAINER_CHECKSUMS = {
    "x86_64": install_protoc.ARCHIVES[("Linux", "x86_64")][1],
    "aarch_64": install_protoc.ARCHIVES[("Linux", "aarch64")][1],
}
FAKE_COMMAND = """\
#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

command = Path(sys.argv[0]).name
stdin = sys.stdin.read() if command == "sha256sum" else ""
with open(os.environ["TEST_CALLS"], "a") as calls:
    calls.write(json.dumps([command, sys.argv[1:], stdin]) + "\\n")
if command == os.environ.get("TEST_FAIL"):
    print(f"{command} failed", file=sys.stderr)
    sys.exit(17)
if command == "uname":
    print(os.environ["TEST_HOST_ARCH"])
elif command == "curl":
    Path(sys.argv[sys.argv.index("--output") + 1]).write_bytes(b"archive")
elif command == "unzip":
    prefix = Path(sys.argv[sys.argv.index("-d") + 1])
    (prefix / "bin").mkdir(parents=True)
    (prefix / "include/google/protobuf").mkdir(parents=True)
    protoc = prefix / "bin/protoc"
    protoc.write_text("#!/bin/sh\\necho 'libprotoc " + os.environ["TEST_PROTOC_VERSION"] + "'\\n")
    protoc.chmod(0o755)
"""


@unittest.skipIf(sys.platform == "win32", "Linux container installer mocks require POSIX executables")
class ContainerInstallerTests(unittest.TestCase):
    def run_script(self, arch, fail="", reported=install_protoc.VERSION):
        temporary = tempfile.TemporaryDirectory(prefix="drasi protoc-")
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        binaries = root / "bin"
        binaries.mkdir()
        for command in ("uname", "curl", "sha256sum", "unzip"):
            binary = binaries / command
            binary.write_text(FAKE_COMMAND)
            binary.chmod(0o755)
        calls_file = root / "calls"
        scratch = root / "scratch"
        scratch.mkdir()
        prefix = root / "installed"
        env = os.environ.copy()
        env.update(
            PATH=f"{binaries}{os.pathsep}{env['PATH']}",
            TMPDIR=str(scratch),
            TEST_HOST_ARCH=arch,
            TEST_FAIL=fail,
            TEST_CALLS=str(calls_file),
            TEST_PROTOC_VERSION=reported,
        )
        result = subprocess.run(
            ["bash", str(CONTAINER_SCRIPT), str(prefix)],
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertTrue(
            calls_file.is_file(),
            f"No mock commands recorded (bash exit {result.returncode}): {result.stderr}",
        )
        calls = [json.loads(line) for line in calls_file.read_text().splitlines()]
        self.assertEqual(list(scratch.iterdir()), [], "download directory leaked")
        return prefix, result, calls

    def test_installs_the_pinned_compiler_and_headers_for_each_host(self):
        version = install_protoc.VERSION
        for host, asset in (
            ("x86_64", "x86_64"),
            ("aarch64", "aarch_64"),
            ("arm64", "aarch_64"),
        ):
            with self.subTest(host=host):
                prefix, result, calls = self.run_script(host)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"libprotoc {version}", result.stdout)
                self.assertTrue((prefix / "bin/protoc").is_file())
                self.assertTrue((prefix / "include/google/protobuf").is_dir())
                self.assertEqual(
                    [call[0] for call in calls],
                    ["uname", "curl", "sha256sum", "unzip"],
                )
                curl_args = calls[1][1]
                self.assertIn("--fail", curl_args)
                self.assertIn(
                    "https://github.com/protocolbuffers/protobuf/releases/download/"
                    f"v{version}/protoc-{version}-linux-{asset}.zip",
                    curl_args,
                )
                self.assertEqual(calls[2][1], ["--check", "-"])
                self.assertEqual(
                    calls[2][2],
                    f"{CONTAINER_CHECKSUMS[asset]}  "
                    f"{curl_args[curl_args.index('--output') + 1]}\n",
                )

    def test_rejects_an_unsupported_host_before_downloading(self):
        prefix, result, calls = self.run_script("riscv64")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unsupported protoc host architecture: riscv64", result.stderr)
        self.assertTrue(all(call[0] == "uname" for call in calls))
        self.assertFalse(prefix.exists())

    def test_a_download_or_checksum_failure_never_unpacks(self):
        for command in ("curl", "sha256sum"):
            with self.subTest(command=command):
                prefix, result, calls = self.run_script("x86_64", fail=command)
                self.assertEqual(result.returncode, 17)
                self.assertIn(f"{command} failed", result.stderr)
                self.assertNotIn("unzip", [call[0] for call in calls])
                self.assertFalse(prefix.exists())

    def test_an_extraction_failure_is_reported(self):
        _, result, _ = self.run_script("x86_64", fail="unzip")
        self.assertEqual(result.returncode, 17)
        self.assertIn("unzip failed", result.stderr)

    def test_a_compiler_of_another_version_is_refused(self):
        _, result, _ = self.run_script("x86_64", reported="3.5.0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unexpected protoc version: libprotoc 3.5.0", result.stderr)


if __name__ == "__main__":
    unittest.main()
