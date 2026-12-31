#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""List the rules of the design that have a test in the code, and those that have none.

The overhaul plan (plan.md, beside this file) says that a test of a rule is
named after the rule: the name of the test function begins with the id of
the rule in small letters, as in

    #[tokio::test]
    async fn s3_a_sender_never_waits_for_a_reader() { ... }

A test of two rules begins with both ids: `s3_g9_a_reader_that_lost_its_place_is_failed`.

    python3 rule_tests.py                      # the count for each group of rules, and the rules without a test
    python3 rule_tests.py --list               # also the tests of each rule
    python3 rule_tests.py --groups C,S,B,F     # only these groups
    python3 rule_tests.py --check --groups P,K # exit code 1 when a rule of these groups has no test

The rules are read from `../rules/computation-graph.md` (P1, K2, S3, LG1, ...)
and from the header of `../drasilib_unit.qnt` (U1 to U8, the groups of the
rules of DrasiLib as a unit). The tests are the functions with a test
attribute in the Rust files under `lib/`, `graph-flow/`, `graph-runner/`,
`lib-integration-tests/` and `components/` (not `components/legacy/`): the
folders that hold the graph.
The query engine and its crates are not read, because a name there such as
`v1_state_round_trips` is not about a rule. A new crate that holds a part of
the graph in another folder is added to `SCANNED` below.

This script counts names. It does not show that a test is a good test of its
rule: a reviewer reads that. A rule with no test here is a fact to report,
never a reason to rename a test that does not test the rule.
"""

import argparse
import pathlib
import re
import subprocess
import sys

OVERHAUL_DIR = pathlib.Path(__file__).resolve().parent
SPEC_DIR = OVERHAUL_DIR.parent
REPO = SPEC_DIR.parent.parent
PAGE = SPEC_DIR / "rules" / "computation-graph.md"
UNIT_MODEL = SPEC_DIR / "drasilib_unit.qnt"

PAGE_RULE = re.compile(r"^- \*\*(?:† )?((?:LG|UF|[A-Z])\d+)[.,]")
UNIT_RULE = re.compile(r"^// - (U\d+)\.")
ATTRIBUTE = re.compile(r"^\s*#\[\s*(?:[a-z_]+::)*(?:test|rstest|test_case)\b")
FUNCTION = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(?:async\s+)?fn\s+([a-z0-9_]+)")
TOKEN = re.compile(r"^(lg|uf|[a-z])(\d+)$")
SCANNED = ("lib/", "graph-flow/", "graph-runner/", "lib-integration-tests/", "components/")
SKIPPED = ("components/legacy/",)


def rules():
    """The ids of the rules, in the order of the page, then U1 to U8."""
    found = []
    for line in PAGE.read_text(encoding="utf-8").splitlines():
        match = PAGE_RULE.match(line)
        if match and match.group(1) not in found:
            found.append(match.group(1))
    for line in UNIT_MODEL.read_text(encoding="utf-8").splitlines():
        match = UNIT_RULE.match(line)
        if match and match.group(1) not in found:
            found.append(match.group(1))
    return found


def group(rule):
    return re.match(r"[A-Z]+", rule).group(0)


def rust_files():
    try:
        listed = subprocess.run(
            ["git", "-C", str(REPO), "ls-files", "--cached", "--others", "--exclude-standard", "*.rs"],
            capture_output=True, text=True, check=True).stdout.splitlines()
    except (OSError, subprocess.CalledProcessError):
        listed = [str(path.relative_to(REPO)) for path in REPO.rglob("*.rs")]
    return [name for name in listed
            if name.startswith(SCANNED) and not name.startswith(SKIPPED) and "/target/" not in name]


def tests(known):
    """For each rule, the tests whose name begins with its id: (name, file)."""
    by_rule = {rule: [] for rule in known}
    for name in rust_files():
        path = REPO / name
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        waiting = 0  # lines since a test attribute: other attributes may follow it
        for line in lines:
            if ATTRIBUTE.match(line):
                waiting = 6
                continue
            if waiting:
                function = FUNCTION.match(line)
                if function:
                    waiting = 0
                    for rule in named_rules(function.group(1), by_rule):
                        by_rule[rule].append((function.group(1), name))
                elif line.strip() and not line.lstrip().startswith(("#[", "//")):
                    waiting = 0
                else:
                    waiting -= 1
    return by_rule


def named_rules(function, by_rule):
    """The rule ids at the start of a test name: `s3_g9_...` names S3 and G9."""
    found = []
    for token in function.split("_"):
        if not TOKEN.match(token) or token.upper() not in by_rule:
            break
        found.append(token.upper())
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--groups", help="only these groups of rules, as in P,K,T (the letters before the number)")
    parser.add_argument("--list", action="store_true", help="print the tests of each rule")
    parser.add_argument("--check", action="store_true", help="exit with 1 when a rule has no test")
    args = parser.parse_args()

    known = rules()
    if args.groups:
        wanted = {name.strip().upper() for name in args.groups.split(",") if name.strip()}
        unknown = wanted - {group(rule) for rule in known}
        if unknown:
            parser.error(f"no rule has the group {', '.join(sorted(unknown))}")
        known = [rule for rule in known if group(rule) in wanted]
    by_rule = tests(known)

    order = []
    for rule in known:
        if group(rule) not in order:
            order.append(group(rule))
    print(f"{'group':<6} {'rules':>5} {'with a test':>11} {'tests':>6}")
    for name in order:
        members = [rule for rule in known if group(rule) == name]
        covered = [rule for rule in members if by_rule[rule]]
        count = len({test for rule in members for test in by_rule[rule]})
        print(f"{name:<6} {len(members):>5} {len(covered):>11} {count:>6}")
    missing = [rule for rule in known if not by_rule[rule]]
    print(f"{len(known)} rules: {len(known) - len(missing)} with a test, {len(missing)} without")
    if missing:
        print("without a test: " + " ".join(missing))
    if args.list:
        for rule in known:
            for function, name in sorted(by_rule[rule]):
                print(f"{rule}\t{function}\t{name}")
    return 1 if args.check and missing else 0


if __name__ == "__main__":
    sys.exit(main())
