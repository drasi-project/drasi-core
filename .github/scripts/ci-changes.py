#!/usr/bin/env python3
"""Decide which CI work a pull request needs from its changed files.

Reads changed paths (one per line) on stdin and prints GitHub step outputs:

  rust=true|false       Rust build, lint, and test jobs must run.
  macos_ffi=true|false  The macOS FFI job must run.

Classification is deny-by-default: any path not listed in NON_RUST_PATTERNS
counts as a Rust change, so new file types run the full pipeline. Events other
than pull_request (pushes to main, manual dispatch) always run everything.
"""

import argparse
import re
import sys

# Paths that cannot affect Rust compilation or any test the Rust jobs run.
# Before adding a path, check that no test script or Rust test reads it.
NON_RUST_PATTERNS = (
    "**/*.md",
    "**/*.png",
    "**/*.svg",
    "**/*.jpg",
    "**/*.gif",
    "LICENSE",
    "_typos.toml",
    "docs/**",
    ".github/ISSUE_TEMPLATE/**",
    ".github/agents/**",
    ".github/aw/**",
    ".github/skills/**",
    # gh-aw compiled workflows and the PR reviewer/triage workflows.
    ".github/workflows/*.lock.yml",
    ".github/workflows/pr-*.yml",
)

# macOS runners are slow and scarce, so the macOS FFI job runs only when the
# FFI layer, its test fixture plugins, or the shared build inputs change.
MACOS_FFI_PATTERNS = (
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/**",
    "components/ffi-primitives/**",
    "components/host-sdk/**",
    "components/plugin-sdk/**",
    # Fixture plugins built by .github/scripts/build-test-plugins.sh.
    "components/bootstrappers/scriptfile/**",
    "components/identity/test-fixture/**",
    "components/reactions/log/**",
    "components/reactions/snapshot-test/**",
    "components/reactions/sse/**",
    "components/sources/http/**",
    "components/sources/mock/**",
    ".github/scripts/build-test-plugins.sh",
    ".github/scripts/ci-changes.py",
    ".github/workflows/ci-changes.yml",
    ".github/workflows/test-ffi.yml",
)

# The pull request files API lists at most 3000 files; a list that long may be
# truncated, so it cannot prove that nothing else changed.
MAX_LISTED_FILES = 3000


def glob_regex(pattern):
    """Translate a GitHub Actions path glob into an anchored regex."""
    parts = []
    i = 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            parts.append("(?:.*/)?")
            i += 3
        elif pattern.startswith("**", i):
            parts.append(".*")
            i += 2
        elif pattern[i] == "*":
            parts.append("[^/]*")
            i += 1
        elif pattern[i] == "?":
            parts.append("[^/]")
            i += 1
        else:
            parts.append(re.escape(pattern[i]))
            i += 1
    return re.compile("".join(parts) + r"\Z")


def matches_any(path, patterns):
    return any(glob_regex(pattern).match(path) for pattern in patterns)


def classify(event, paths):
    if event != "pull_request" or not paths or len(paths) >= MAX_LISTED_FILES:
        return {"rust": True, "macos_ffi": True}
    return {
        "rust": any(not matches_any(path, NON_RUST_PATTERNS) for path in paths),
        "macos_ffi": any(matches_any(path, MACOS_FFI_PATTERNS) for path in paths),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--event", required=True, help="github.event_name")
    args = parser.parse_args()
    paths = [line.strip() for line in sys.stdin if line.strip()]
    for name, value in classify(args.event, paths).items():
        print(f"{name}={str(value).lower()}")


if __name__ == "__main__":
    main()
