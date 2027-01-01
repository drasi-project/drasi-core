#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Check DrasiLib's code against the accepted lifecycle model.

Runs the tests of `drasi-lib` and of the test graph, with its random runs, with
the record of published state changes switched on
(`DRASI_LIFECYCLE_TRANSITIONS`, see `record_published` in
`src/graph/component/lifecycle/model.rs`), then judges every change of a
component's state that any test made:

- a change in the model's table (`TRANSITIONS` in `component_state.qnt`) is
  allowed;
- a change in `lifecycle_differences.tsv` is a known defect of the code;
- any other change fails the check.

A line of `lifecycle_differences.tsv` also fails the check when the model has
its change, or when no test makes its change any more: the list only gets
shorter.

    python3 lib/spec/conformance.py                 # run the tests, then judge
    python3 lib/spec/conformance.py --record FILE   # judge a record made earlier
    python3 lib/spec/conformance.py --record FILE --partial   # a record of some tests only
    python3 lib/spec/conformance.py --partial -- -E 'test(reconciliation)'   # run some tests only
"""

import argparse
import collections
import os
import pathlib
import re
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
MODEL = HERE / "component_state.qnt"
DIFFERENCES = HERE / "lifecycle_differences.tsv"
VARIABLE = "DRASI_LIFECYCLE_TRANSITIONS"
# One selection of crates for every test run: another one would be built separately.
TESTS = [
    "cargo", "nextest", "run", "--locked", "--no-fail-fast",
    "-p", "drasi-lib", "-p", "drasi-test-graph",
]


def model_table():
    """The pairs of `TRANSITIONS`, with `-` for a component not in the graph."""
    text = MODEL.read_text()
    start = text.index("pure val TRANSITIONS:")
    body = text[start:text.index("\n  )\n", start)]
    pairs = set()
    for line in body.splitlines()[1:]:
        for a, b in re.findall(r"\((\w+),\s*(\w+)\)", line.split("//")[0]):
            pairs.add(tuple("-" if name == "NotInGraph" else name for name in (a, b)))
    return pairs


def known_differences():
    """The lines of `lifecycle_differences.tsv`: pair -> (step, text)."""
    known = {}
    for number, line in enumerate(DIFFERENCES.read_text().splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) != 4 or (parts[0], parts[1]) in known:
            sys.exit(f"{DIFFERENCES.name}:{number}: not `from to step text`, or a repeated line")
        known[(parts[0], parts[1])] = (parts[2], parts[3])
    return known


def read_record(path):
    """The changes of a record: pair -> count, and pair -> the tests that made it."""
    count = collections.Counter()
    tests = collections.defaultdict(set)
    with open(path, errors="replace") as record:
        for line in record:
            parts = line.rstrip("\n").split("\t")
            if len(parts) != 4:
                continue
            pair = (parts[0], parts[1])
            count[pair] += 1
            tests[pair].add(parts[3])
    return count, tests


def run_tests(record, extra):
    env = dict(os.environ, **{VARIABLE: str(record)})
    command = TESTS + extra
    print("running:", " ".join(command), flush=True)
    done = subprocess.run(command, cwd=HERE.parent.parent, env=env, check=False)
    return done.returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--record", help="judge this record instead of running the tests")
    parser.add_argument(
        "--partial", action="store_true",
        help="the record is of some tests only: a known difference may be absent",
    )
    parser.add_argument(
        "nextest", nargs="*",
        help="more arguments for `cargo nextest run`, after `--`; use with --partial",
    )
    args = parser.parse_args()
    if args.nextest and not args.partial:
        sys.exit("a run of some tests only needs --partial")

    table = model_table()
    known = known_differences()
    failures = []
    for pair in sorted(set(known) & table):
        failures.append(f"{pair[0]} -> {pair[1]} is in the model's table: delete its line")

    tests_failed = False
    if args.record:
        count, tests = read_record(args.record)
    else:
        with tempfile.TemporaryDirectory() as folder:
            record = pathlib.Path(folder) / "transitions.tsv"
            tests_failed = run_tests(record, args.nextest) != 0
            if not record.exists():
                sys.exit("the tests wrote no record")
            count, tests = read_record(record)

    for pair in sorted(set(count) - table - set(known)):
        names = sorted(tests[pair])
        failures.append(
            f"{pair[0]} -> {pair[1]} is not in the model: {count[pair]} changes in "
            f"{len(names)} tests, for example {names[0]}"
        )
    if not args.partial:
        for pair in sorted(set(known) - set(count)):
            failures.append(
                f"{pair[0]} -> {pair[1]} is a known difference that no test makes: "
                f"delete its line (step {known[pair][0]})"
            )
    if tests_failed:
        failures.append("the test run failed: its record is not complete")

    by_step = collections.Counter()
    for pair in set(known) & set(count):
        by_step[known[pair][0]] += 1
    never = sorted(table - set(count))
    print()
    print(f"In the model's table and seen: {len(set(count) & table)} of {len(table)}")
    print(f"In the model's table and never seen: {len(never)}")
    for pair in never:
        print(f"  {pair[0]} -> {pair[1]}")
    print(f"Known differences seen: {len(set(known) & set(count))} of {len(known)}")
    for step in sorted(by_step):
        print(f"  step {step}: {by_step[step]}")
    for failure in failures:
        print("FAIL:", failure)
    all_tests = set().union(*tests.values()) if tests else set()
    print()
    print(
        f"{sum(count.values())} state changes from {len(all_tests)} tests: "
        f"{len(set(count) & table)} kinds in the model, "
        f"{len(set(count) & set(known))} known differences, "
        f"{len(set(count) - table - set(known))} not allowed; "
        f"{'FAILED' if failures else 'passed'}"
    )
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
