#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Compare the examples of the page of call sites with the tests that compile them.

Four parts of call-sites.md (beside this file) have examples that are also in
a test program, where they are compiled and run:

- section 1, how a component is written: the test program `contract`, under
  `components/contracts/tests/contract/`, and for what a host writes the
  program `page`;
- section 2.2, a component in a whole graph: the test program `test_graph`,
  under `components/test-graph/tests/test_graph/`;
- section 3.1, what a host writes, and section 4, the definition: the test
  program `page`, under `components/test-graph/tests/page/`.

This script says which examples of the page are not there as the page has
them.

    python3 page_examples.py           # each example that differs, and the count
    python3 page_examples.py --list    # also where each example was found
    python3 page_examples.py --check   # exit code 1 when an example differs

It reads every fenced block of a part in the language of that part: YAML in
section 4, and Rust in the others. A block is found when
its text is one run of text inside one test file, after all white space is
removed from both. So a difference in line breaks or indentation is not
reported.

A block that is a list of single lines, which the tests have at different
places, has the line

    <!-- each line is in the tests -->

before its fence. Such a block is found when each of its lines is in a test
file, without the comment at the end of the line.

A block that cannot be in the tests, such as the code of a part that is not
built yet, has the line

    <!-- not compiled -->

before its fence. The script lists these blocks and counts them. This mark
on a block that is in the tests is a difference too: the mark is then old.

This script compares text. That the tests compile and pass is for the test
run to show.
"""

import argparse
import pathlib
import re
import sys

OVERHAUL_DIR = pathlib.Path(__file__).resolve().parent
REPO = OVERHAUL_DIR.parent.parent.parent
PAGE = OVERHAUL_DIR / "call-sites.md"
CONTRACT = REPO / "components" / "contracts" / "tests" / "contract"
TEST_GRAPH = REPO / "components" / "test-graph" / "tests" / "test_graph"
HOST = REPO / "components" / "test-graph" / "tests" / "page"
# The heading that begins a part, the language of its blocks, and the folders of its tests.
PARTS = (
    ("## 1. ", "rust", (CONTRACT, HOST)),
    ("### 2.2 ", "rust", (TEST_GRAPH,)),
    ("### 3.1 ", "rust", (HOST,)),
    ("## 4. ", "yaml", (HOST,)),
)

MARK = "<!-- not compiled -->"
LINES = "<!-- each line is in the tests -->"
HEADING = re.compile(r"^(##+) ")
FENCE = re.compile(r"^```(.*)$")
COMMENT = re.compile(r"\s+//.*$")


def squeezed(text):
    return "".join(text.split())


def blocks():
    """The blocks of the parts: (line, heading, the mark before it, text, part)."""
    found = []
    lines = PAGE.read_text(encoding="utf-8").splitlines()
    part = None      # the index of the part that this line is in
    depth = 0        # the number of `#` of the heading that began the part
    heading = ""
    before = ""      # the last line that is not empty, before a fence
    opened = None    # the open block: (line, language, mark, its lines)
    for number, line in enumerate(lines, 1):
        fence = FENCE.match(line)
        if opened is not None:
            if fence:
                start, language, mark, text = opened
                if part is not None and language == PARTS[part][1]:
                    found.append((start, heading, mark, "\n".join(text), part))
                opened = None
                before = ""
            else:
                opened[3].append(line)
        elif fence:
            opened = (number, fence.group(1).strip(), before if before in (MARK, LINES) else "", [])
        else:
            level = HEADING.match(line)
            if level:
                heading = line.lstrip("# ")
                begun = next((index for index, (start, *_) in enumerate(PARTS) if line.startswith(start)), None)
                if begun is not None:
                    part, depth = begun, len(level.group(1))
                elif part is not None and len(level.group(1)) <= depth:
                    part = None
            if line.strip():
                before = line.strip()
    if opened is not None:
        sys.exit(f"{PAGE.name}:{opened[0]}: the block has no end")
    return found


def missing_line(text, tests):
    """The first line of the block that no test file has, or None."""
    for line in text.splitlines():
        wanted = squeezed(COMMENT.sub("", line))
        if wanted and not any(wanted in test for test in tests.values()):
            return line.strip()
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--list", action="store_true", help="print where each example was found")
    parser.add_argument("--check", action="store_true", help="exit with 1 when an example differs")
    args = parser.parse_args()

    tests = []
    for *_, folders in PARTS:
        files = {}
        for folder in folders:
            found = sorted(folder.glob("*.rs"))
            if not found:
                sys.exit(f"there are no tests in {folder}")
            files.update({f"{folder.name}/{path.name}": squeezed(path.read_text(encoding="utf-8")) for path in found})
        tests.append(files)
    examples = blocks()
    for index, (start, *_) in enumerate(PARTS):
        if not any(part == index for *_, part in examples):
            sys.exit(f"the part `{start.strip()}` of {PAGE.name} has no example")

    same = different = not_compiled = 0
    for line, heading, mark, text, part in examples:
        where = f"{PAGE.name}:{line} ({heading})"
        wanted = squeezed(text)
        file = next((name for name, test in tests[part].items() if wanted and wanted in test), None)
        if mark == LINES:
            lost = missing_line(text, tests[part])
            if lost is None:
                same += 1
                if args.list:
                    print(f"same: {where}: each line is in the tests")
            else:
                different += 1
                print(f"DIFFERENT: {where}: no test file has the line `{lost}`")
        elif mark == MARK and file is None:
            not_compiled += 1
            print(f"not compiled: {where}")
        elif mark == MARK:
            different += 1
            print(f"DIFFERENT: {where} is marked as not compiled, and is in {file}")
        elif file is None:
            different += 1
            print(f"DIFFERENT: {where} is in no test file as the page has it")
        else:
            same += 1
            if args.list:
                print(f"same: {where} is in {file}")
    print(f"{len(examples)} examples: {same} as in the tests, {different} different, {not_compiled} not compiled")
    return 1 if args.check and different else 0


if __name__ == "__main__":
    sys.exit(main())
