#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Keep host and plugin allocations on System (see deny.toml and #378)."""

import hashlib
from pathlib import Path
import re
import sys

from check_code_names import rust_code, rust_without_strings, tracked


# Hash through the static, including System's import and the measurement helpers.
# Review all allocation paths before updating a digest.
REVIEWED = {
    "components/host-sdk/examples/plugin_fast_path.rs":
        "56b6704ecd9738bffb6b8a0b7d7b2da4bc22507d77f7b59383c5f58579b750f4",
    "lib/benches/core_resource_soak.rs":
        "3a5ec548ae535087157468ec4aeda3e16c6a73b9fad6039e649c3946c7009116",
    "lib/benches/fast_path.rs":
        "4b8ae2cbf62a3fe2da83542eacd26b20f77d9f3390c0387cf699801bde54982b",
}
DECLARATION = "static ALLOCATOR: MeasuredSystem = MeasuredSystem;"
ATTRIBUTE = re.compile(r"#\s*\[\s*(?:cfg_attr\s*\([^]]*?,\s*)?(?:r#)?global_allocator\b")


def violations(path, source):
    if "global_allocator" not in source:
        return []
    if path in REVIEWED:
        prefix, declaration, rest = source.partition(DECLARATION)
        digest = hashlib.sha256((prefix + declaration).encode()).hexdigest()
        if declaration and digest == REVIEWED[path]:
            source = "\n" * prefix.count("\n") + rest
    code = rust_without_strings(rust_code(source))
    errors = []
    for match in ATTRIBUTE.finditer(code):
        line = source.count("\n", 0, match.start()) + 1
        errors.append(
            f"{path}:{line}: unreviewed global allocator; "
            "host and plugins must share System (see deny.toml)"
        )
    return errors


def main():
    root = Path(__file__).resolve().parents[1]
    errors = []
    for path in tracked(root):
        if path.endswith(".rs"):
            errors.extend(violations(path, (root / path).read_text(encoding="utf-8")))
    if errors:
        sys.exit("\n".join(errors))
    print("Global allocator check passed")


if __name__ == "__main__":
    main()
