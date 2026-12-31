#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.
"""The public methods of `DrasiLib` and of its builder, in the code and on the agreed page.

Step 6.6 of `plan.md`: the public methods are the lists of sections 3.2 and 3.3 of
`call-sites.md`, and every other one goes. This script reads both and prints the difference.

    python3 lib/spec/overhaul/api_surface.py            # the two lists, compared
    python3 lib/spec/overhaul/api_surface.py --check    # exit 1 if they differ

It reads source text, so it sees a method only where it is written as `pub fn` or
`pub async fn` directly in an `impl DrasiLib` or `impl DrasiLibBuilder` block of `lib/src`.
"""
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
LIB = os.path.normpath(os.path.join(HERE, "..", ".."))
PAGE = os.path.join(HERE, "call-sites.md")
TYPES = {"DrasiLib": "### 3.2 ", "DrasiLibBuilder": "### 3.3 "}


def on_the_page(heading):
    """The names in the first table after `heading` whose head is `| For | Methods |`."""
    lines = open(PAGE, encoding="utf-8").read().split("\n")
    start = next(n for n, line in enumerate(lines) if line.startswith(heading))
    names, inside = [], False
    for line in lines[start + 1:]:
        if line.startswith("### ") or line.startswith("## "):
            break
        if line.startswith("| For | Methods |"):
            inside = True
            continue
        if inside:
            if not line.startswith("|"):
                break
            if set(line) <= set("|- "):
                continue
            names += re.findall(r"`(\w+)`", line.split("|")[2])
    return names


def in_the_code(type_name):
    """Each public method of `type_name`, with the file that has it."""
    found = {}
    opens = re.compile(r"^impl(<[^>]*>)? (?:crate::|super::)?%s\b[^{]*\{\s*$" % type_name)
    method = re.compile(r"^    pub (?:async )?fn (\w+)")
    for folder, _, files in os.walk(os.path.join(LIB, "src")):
        for name in files:
            path = os.path.join(folder, name)
            relative = os.path.relpath(path, LIB)
            if not name.endswith(".rs") or name == "tests.rs" or "/tests/" in relative:
                continue
            inside, for_tests = False, False
            for line in open(path, encoding="utf-8"):
                if not inside:
                    inside = bool(opens.match(line))
                    continue
                if line.startswith("}"):
                    inside = False
                    continue
                if line.startswith("    #[cfg(test)]") or line.startswith("    #[cfg(any(test"):
                    for_tests = True
                    continue
                found_method = method.match(line)
                if found_method and not for_tests:
                    found[found_method.group(1)] = relative
                if line.startswith("    pub") or line.startswith("    fn") or line.startswith("    async fn"):
                    for_tests = False
    return found


def main():
    differ = False
    for type_name, heading in TYPES.items():
        page = on_the_page(heading)
        code = in_the_code(type_name)
        missing = [name for name in page if name not in code]
        extra = sorted(name for name in code if name not in page)
        print(f"{type_name}: {len(page)} methods on the page, {len(code)} public in the code")
        print(f"  on the page, not in the code ({len(missing)}): " + (", ".join(missing) or "none"))
        print(f"  in the code, not on the page ({len(extra)}):")
        for name in extra:
            print(f"    {name}  ({code[name]})")
        differ = differ or bool(missing) or bool(extra)
    if "--check" in sys.argv and differ:
        sys.exit(1)


if __name__ == "__main__":
    main()
