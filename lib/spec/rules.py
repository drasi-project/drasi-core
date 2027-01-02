#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Tie each rule of the Computation Graph to the checks that test it.

The rules are on one page: rules/computation-graph.md. Six models in this
folder hold them: component_state.qnt, graph_topology.qnt and
dependency_wait.qnt for the plumbing, mcg.qnt and lcg.qnt for the flow of
data, and graph_flow.qnt for the two together. The header of each model lists
its rules, and each check names the rules that it tests in a comment:
`// [S1, A1] ...`. This script reads the page, the six models and the two
lists of broken-rule tests (mutants/mcg.json and mutants/lcg.json). It writes
rules/rules-and-checks.md, and it fails when the page and the models do not
agree:

- a rule of the page has no check, and the page does not say why (its section
  "Rules that the models do not check");
- that section names a rule that does have a check, or that is not on the page;
- a check names a rule that is not on the page;
- a check that names a rule is run on no instance;
- a broken-rule test names a rule that is not on the page, or a check that a
  model does not have;
- the part that mcg.qnt and lcg.qnt share is not the same text in both;
- the rules in the header of mcg.qnt or lcg.qnt are not the words of the page;
- the rules in the header of another model are not the rules of the page: a
  rule is in one and not in the other.

    python3 rules.py                # write rules/rules-and-checks.md, and report
    python3 rules.py --check        # report only
    python3 rules.py --header mcg   # print the rules for the header of a model

It runs no model checker. `check.py` runs the checks, and `mutants.py` runs
the broken-rule tests.
"""

import argparse
import json
import pathlib
import re
import sys
import textwrap

HERE = pathlib.Path(__file__).resolve().parent
PAGE = HERE / "rules" / "computation-graph.md"
TABLE = HERE / "rules" / "rules-and-checks.md"
SPEC = HERE                         # the models
TESTS = HERE / "mutants"            # the lists of broken-rule tests
# The two models of the flow have their rules in the words of the page, a part
# that is the same text in both, and broken-rule tests.
FLOW = ("mcg", "lcg")
# The other models, each with the letters of the rules that its header lists.
LETTERS = {"component_state": "P", "graph_topology": "KTDV", "dependency_wait": "W", "graph_flow": "G"}
MODELS = ("component_state", "graph_topology", "dependency_wait", "mcg", "lcg", "graph_flow")
ORDER = "PKTDVWCSBFMLAG"
NOT_CHECKED_SECTION = "Rules that the models do not check"
LAST_SECTION = "Where the owner's words are"
SHARED_BEGIN = "  // ==== The rules that the mcg and the lcg share."
SHARED_END = "  // ==== The end of the shared part."
RULE = re.compile(r"^- \*\*(† )?([A-Z]\d+)[.,] ?(.*?)\*\*(.*)$")
WHOLE = re.compile(r"^- \*\*(?:† )?([A-Z]\d+)([.,].*?)\*\*(.*)$")
HEADER_RULE = re.compile(r"^// - ([A-Z]\d+)\. ", re.M)
NOT_CHECKED = re.compile(r"^- \*\*([A-Z]\d+(?:, [A-Z]\d+)*)\.\*\* ?(.*)$")
TAGGED = re.compile(r"  // \[([A-Z0-9, ]+)\] ([^\n]*)\n((?:  //[^\n]*\n)*)  (?:val|temporal) (\w+)")
GROUP = re.compile(r"^  val (\w+) = and \{(.*?)^  \}", re.M | re.S)
GROUP_ONE_LINE = re.compile(r"^  val (\w+) = and \{([^\n]*)\}$", re.M)
CHECK = re.compile(r"^// check: (\w+) (invariant|temporal) (\w+) (holds|violated)(?: -- (.*))?$", re.M)


def order(rule):
    return (ORDER.index(rule[0]), int(rule[1:]))


def sections():
    """The lines of the page, each with the title of its section."""
    title = ""
    for line in PAGE.read_text().splitlines():
        heading = re.match(r"^## \d+\. (.*)$", line)
        if heading:
            title = heading.group(1)
        else:
            yield title, line


def read_page():
    rules, not_checked, added = {}, {}, set()
    for section, line in sections():
        if section == NOT_CHECKED_SECTION:
            if NOT_CHECKED.match(line):
                ids, reason = NOT_CHECKED.match(line).groups()
                for rule in ids.split(", "):
                    not_checked[rule] = reason
        elif section and section != LAST_SECTION and RULE.match(line):
            mark, rule, title, rest = RULE.match(line).groups()
            title = title.strip().rstrip(".")
            rules[rule] = title if not title.startswith("for ") else rest.strip().split(". ")[0].rstrip(".") + "."
            if mark:
                added.add(rule)
    return rules, not_checked, added


def header_rules(name):
    """The rules of one model of the flow as the comment lines of its header,
    in the words of the page. The lcg has the rules of the logged graph (L)
    and the additions that name only those. The mcg has every other rule of
    the flow."""
    lines = []
    for section, line in sections():
        found = WHOLE.match(line) if section not in ("", NOT_CHECKED_SECTION, LAST_SECTION) else None
        if not found or found.group(1)[0] not in "CSBFMLA":
            continue
        rule, title, rest = found.groups()
        named = re.findall(r"[A-Z]\d+", title) if rule[0] == "A" else [rule]
        if all(r[0] == "L" for r in named) != (name == "lcg"):
            continue
        lines += textwrap.wrap(
            f"{rule}{title}{rest}", width=78, initial_indent="// - ", subsequent_indent="//   ",
            break_long_words=False, break_on_hyphens=False,
        )
    return "\n".join(lines) + "\n"


def read_model(name):
    text = (SPEC / f"{name}.qnt").read_text()
    tagged = {}
    for tags, first, more, prop in TAGGED.findall(text):
        words = " ".join([first] + [line.strip()[2:].strip() for line in more.splitlines()])
        tagged[prop] = ([tag.strip() for tag in tags.split(",")], words)
    groups = {}
    for pattern in (GROUP, GROUP_ONE_LINE):
        for prop, body in pattern.findall(text):
            groups[prop] = re.findall(r"\w+", body)

    def expand(prop):
        return [prop] if prop not in groups else [prop] + [p for member in groups[prop] for p in expand(member)]

    runs, witnesses = {}, []
    for instance, _kind, prop, expected, note in CHECK.findall(text):
        if expected == "holds":
            for p in {prop, *expand(prop)}:
                runs.setdefault(p, []).append(instance)
        if note.startswith("witness:"):
            witnesses.append((instance, note[len("witness:"):].strip()))
    begin, end = text.find(SHARED_BEGIN), text.find(SHARED_END)
    shared = text[begin:end] if begin >= 0 and end > begin else None
    return {"tagged": tagged, "runs": runs, "witnesses": witnesses, "shared": shared, "text": text}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="report only; do not write rules/rules-and-checks.md")
    parser.add_argument("--header", metavar="MODEL", choices=FLOW,
                        help="print the rules for the header of mcg or lcg, and stop")
    args = parser.parse_args()
    if args.header:
        print(header_rules(args.header), end="")
        return 0

    rules, not_checked, added = read_page()
    models = {name: read_model(name) for name in MODELS}
    problems = []

    if models["mcg"]["shared"] is None or models["mcg"]["shared"] != models["lcg"]["shared"]:
        problems.append("the shared part is not the same text in mcg.qnt and lcg.qnt")
    for name in FLOW:
        if header_rules(name) not in models[name]["text"]:
            problems.append(f"{name}.qnt: the rules in its header are not the words of the page (python3 rules.py --header {name})")
    for name, letters in LETTERS.items():
        in_header = {rule for rule in HEADER_RULE.findall(models[name]["text"]) if rule[0] in letters}
        on_page = {rule for rule in rules if rule[0] in letters}
        for rule in sorted(in_header - on_page, key=order):
            problems.append(f"{name}.qnt: its header has {rule}, which is not on the page")
        for rule in sorted(on_page - in_header, key=order):
            problems.append(f"the page has {rule}, which the header of {name}.qnt does not have")

    checks = {rule: {} for rule in rules}            # rule -> check -> the models that run it
    words = {}
    for name, model in models.items():
        for prop, (tags, text) in model["tagged"].items():
            words[prop] = text
            if prop not in model["runs"]:
                problems.append(f"{name}.qnt: the check {prop} is run on no instance")
            for tag in tags:
                if tag not in rules:
                    problems.append(f"{name}.qnt: the check {prop} names {tag}, which is not on the page")
                else:
                    checks[tag].setdefault(prop, []).append(name)

    tests = {rule: 0 for rule in rules}
    for name in FLOW:
        for entry in json.loads((TESTS / f"{name}.json").read_text()):
            if entry["rule"] not in rules:
                problems.append(f"mutants/{name}.json: a test names {entry['rule']}, which is not on the page")
            else:
                tests[entry["rule"]] += 1
            # A test can run in another model that imports this one.
            file = entry.get("file", f"{name}.qnt")
            if not re.search(rf"^  (?:val|temporal) {entry['property']}\b", (HERE / file).read_text(), re.M):
                problems.append(f"mutants/{name}.json: {file} has no check {entry['property']}")

    for rule in sorted(rules, key=order):
        if not checks[rule] and rule not in not_checked:
            problems.append(f"{rule} has no check, and the page does not say why")
        if checks[rule] and rule in not_checked:
            problems.append(f"the page says that {rule} has no check, and it has one")
    for rule in not_checked:
        if rule not in rules:
            problems.append(f"the page names {rule} as not checked, and has no such rule")

    out = [
        "# The rules and the checks that test them",
        "",
        "`../rules.py` wrote this file from `computation-graph.md`, the six models of those rules in `lib/spec`,",
        "and the two lists of broken-rule tests for `mcg.qnt` and `lcg.qnt` (`../mutants/`).",
        "Do not change it by hand: change the page or a model, and run `python3 lib/spec/rules.py`.",
        "",
        "- A check is a statement in a model that the model checker tests in every state that the small graphs can reach.",
        "- A broken-rule test changes one rule in a copy of a model and expects a check to fail. It shows that the check",
        "  does test the rule.",
        "- † marks a rule that Claude added. The owner did not decide it on its own.",
        "",
        "## Each rule",
        "",
        "| Rule | Checks | Broken-rule tests |",
        "|---|---|---|",
    ]
    for rule in sorted(rules, key=order):
        mark = "† " if rule in added else ""
        if checks[rule]:
            cell = "<br>".join(
                f"`{prop}` ({' and '.join(names)})" for prop, names in sorted(checks[rule].items())
            )
        else:
            cell = "No check. " + not_checked.get(rule, "")
        out.append(f"| {mark}**{rule}.** {rules[rule]} | {cell} | {tests[rule] or ''} |")
    out += ["", "## What each check says", ""]
    for prop in sorted(words):
        names = [name for name in MODELS if prop in models[name]["tagged"]]
        instances = sorted({i for name in names for i in models[name]["runs"].get(prop, [])})
        out.append(f"- `{prop}` ({' and '.join(names)}). {words[prop]} Run on {len(instances)} small graphs.")
    out += ["", "## What the small graphs are shown to do", "",
            "Each line is a thing that a model can do. A check that says it never happens is expected to fail, and does.", ""]
    for name in MODELS:
        for instance, note in models[name]["witnesses"]:
            out.append(f"- {name}, `{instance}`: {note}")
    text = "\n".join(out) + "\n"

    covered = sum(1 for rule in rules if checks[rule])
    print(f"{len(rules)} rules on the page: {covered} with a check, {len(rules) - covered} without")
    print(f"{len(words)} checks that name a rule, {sum(tests.values())} broken-rule tests")
    for problem in problems:
        print("PROBLEM  " + problem)
    if not args.check and not problems:
        TABLE.write_text(text)
        print("wrote rules/rules-and-checks.md")
    print("the page and the models agree" if not problems else f"{len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
