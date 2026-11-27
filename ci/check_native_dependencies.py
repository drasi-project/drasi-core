#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Check independently selected native builds, not a feature-unified workspace."""

import json
import pathlib
import subprocess
import sys

FORBIDDEN = {
    "drasi-lib",
    "drasi-core",
    "drasi-plugin-sdk",
    "drasi-query-cypher",
    "drasi-query-gql",
    "drasi-functions-cypher",
    "drasi-functions-gql",
}
QUERY_PLUGIN = "drasi-computation-transformer-query"
QUERY_ENGINE = {
    "drasi-core",
    "drasi-query-cypher",
    "drasi-query-gql",
    "drasi-functions-cypher",
    "drasi-functions-gql",
}


def cargo(*arguments):
    result = subprocess.run(["cargo", *arguments], text=True, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"cargo {' '.join(arguments)} failed:\n{result.stderr}")
    return result.stdout


def forbidden_dependencies(tree, package=None):
    forbidden = FORBIDDEN - QUERY_ENGINE if package == QUERY_PLUGIN else FORBIDDEN
    return forbidden.intersection(
        line.split()[0] for line in tree.splitlines() if line.split()
    )


def dependency_selections(native):
    packages = ["drasi-core-types", "drasi-computation-contracts", "drasi-computation-plugin-sdk", *native]
    for package in packages:
        yield package, ["dynamic-plugin"] if package in native else []
    yield "drasi-computation-plugin-sdk", ["otel-context"]


# Host SDK modules serving native plugins; the legacy descriptor loader is the
# only remaining user of the legacy plugin SDK.
HOST_NATIVE_MODULES = [
    "components/host-sdk/src/computation",
    "components/host-sdk/src/management",
    "components/host-sdk/src/registry",
    "components/host-sdk/src/management.rs",
    "components/host-sdk/src/abi_families.rs",
]


def legacy_sdk_uses(root):
    uses = []
    for module in HOST_NATIVE_MODULES:
        path = root / module
        files = sorted(path.rglob("*.rs")) if path.is_dir() else [path]
        for file in files:
            for number, line in enumerate(file.read_text().splitlines(), 1):
                if "drasi_plugin_sdk" in line:
                    uses.append(f"{file.relative_to(root)}:{number}")
    return uses


def main():
    metadata = json.loads(cargo("metadata", "--locked", "--no-deps", "--format-version", "1"))
    native = sorted(
        package["name"]
        for package in metadata["packages"]
        if (package.get("metadata") or {}).get("drasi-plugin", {}).get("abi-family") == "computation"
    )
    if not native:
        raise RuntimeError("No native plugin declarations were found; isolation was not checked.")
    failed = []
    for package, features in dependency_selections(native):
        arguments = ["tree", "--locked", "-p", package, "--edges", "normal,build", "--prefix", "none", "--format", "{p}"]
        if features:
            arguments += ["--features", ",".join(features)]
        label = f"{package} [{','.join(features)}]" if features else package
        unwanted = forbidden_dependencies(cargo(*arguments), package)
        if unwanted:
            failed.append(f"{label}: {', '.join(sorted(unwanted))}")
        else:
            print(f"{label}: native dependency policy satisfied")
    root = pathlib.Path(metadata["workspace_root"])
    uses = legacy_sdk_uses(root)
    if uses:
        failed.append("host-sdk native modules use drasi_plugin_sdk: " + ", ".join(uses))
    else:
        print("host-sdk native modules: no legacy plugin SDK use")
    if failed:
        raise RuntimeError("Native dependency isolation failed:\n" + "\n".join(failed))


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, ValueError) as error:
        print(error, file=sys.stderr)
        sys.exit(1)
