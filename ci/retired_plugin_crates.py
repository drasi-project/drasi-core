#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Print the workspace plugin crates of the retired plugin family, one per line.

These crates still build because other crates link them until they move out of
the workspace, but their own tests no longer run. With --exclude-args, print
them as `--exclude <name>` Cargo arguments on one line.
"""

import json
import pathlib
import subprocess
import sys

RETIRED_DIRECTORIES = (
    "sources",
    "reactions",
    "bootstrappers",
    "identity",
    "secret_stores",
    "state_stores",
    "wals",
    "kubernetes-common",
    "neo4j-common",
    "oracle-common",
)


def retired(metadata):
    components = pathlib.Path(metadata["workspace_root"]) / "components"
    roots = [components / directory for directory in RETIRED_DIRECTORIES]
    return sorted(
        package["name"]
        for package in metadata["packages"]
        if any(root in pathlib.Path(package["manifest_path"]).parents for root in roots)
    )


def main():
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        text=True, capture_output=True, check=True,
    ).stdout)
    names = retired(metadata)
    if not names:
        sys.exit("No retired plugin crates found in the workspace")
    if sys.argv[1:] == ["--exclude-args"]:
        print(" ".join(f"--exclude {name}" for name in names))
    elif not sys.argv[1:]:
        print("\n".join(names))
    else:
        sys.exit("usage: retired_plugin_crates.py [--exclude-args]")


if __name__ == "__main__":
    main()
