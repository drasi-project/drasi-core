#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Check independently selected plugin builds, not a feature-unified workspace."""

import json
import pathlib
import subprocess
import sys

FORBIDDEN = {
    "drasi-lib",
    "drasi-core",
    "drasi-query-cypher",
    "drasi-query-gql",
    "drasi-functions-cypher",
    "drasi-functions-gql",
}
QUERY_PLUGIN = "drasi-continuous-model-query"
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


def dependency_selections(plugins):
    packages = ["drasi-core-types", "drasi-contracts", "drasi-plugin-sdk", *plugins]
    for package in packages:
        yield package, ["dynamic-plugin"] if package in plugins else []
    yield "drasi-plugin-sdk", ["otel-context"]


# Host-side crates no plugin declares, in any dependency section (normal,
# build, dev or optional). Shared protocol helpers are allowed; Drasi runtime
# APIs come through the plugin SDK. A test that needs a DrasiLib graph lives
# in the Host SDK's test suites.
DECLARED_FORBIDDEN = {"drasi-lib", "drasi-host-sdk"}


def declared_host_dependencies(package):
    return sorted(
        {dependency["name"] for dependency in package["dependencies"]}
        & DECLARED_FORBIDDEN
    )


# Retired crates kept for reference only; nothing in the build may use them.
RETIRED_DIRECTORY = "components/legacy"


def retired_packages(metadata):
    retired = pathlib.Path(metadata["workspace_root"]) / RETIRED_DIRECTORY
    return sorted(
        package["name"]
        for package in metadata["packages"]
        if pathlib.Path(package["manifest_path"]).is_relative_to(retired)
    )


def main():
    metadata = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    members = set(metadata["workspace_members"])
    plugins = sorted(
        package["name"]
        for package in metadata["packages"]
        if package["id"] in members
        and "drasi-plugin" in (package.get("metadata") or {})
    )
    if not plugins:
        raise RuntimeError("No plugin declarations were found; isolation was not checked.")
    failed = []
    for package in metadata["packages"]:
        if package["name"] in plugins:
            declared = declared_host_dependencies(package)
            if declared:
                failed.append(f"{package['name']} declares {', '.join(declared)}")
    for package, features in dependency_selections(plugins):
        arguments = ["tree", "--locked", "-p", package, "--edges", "normal,build", "--prefix", "none", "--format", "{p}"]
        if features:
            arguments += ["--features", ",".join(features)]
        label = f"{package} [{','.join(features)}]" if features else package
        unwanted = forbidden_dependencies(cargo(*arguments), package)
        if unwanted:
            failed.append(f"{label}: {', '.join(sorted(unwanted))}")
        else:
            print(f"{label}: plugin dependency policy satisfied")
    retired = retired_packages(metadata)
    if retired:
        failed.append(f"the dependency graph uses crates under {RETIRED_DIRECTORY}: " + ", ".join(retired))
    else:
        print(f"dependency graph: no crate under {RETIRED_DIRECTORY}")
    if failed:
        raise RuntimeError("Plugin dependency isolation failed:\n" + "\n".join(failed))


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, ValueError) as error:
        print(error, file=sys.stderr)
        sys.exit(1)
