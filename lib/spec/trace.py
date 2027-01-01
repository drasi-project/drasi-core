#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Read a counterexample of the model checker: what each step changes, and which properties its last state breaks.

    python3 trace.py <instance> <file with the output> [<property>...]

TLC checks the invariants of an instance together, as one conjunction, and names none of them. A whole state
is a page long. So this script prints for each step only the values that change. Then it writes the last state
into a copy of the model and lets the simulator evaluate each invariant there, which takes seconds. Without
names these are the invariants that the `// check:` lines expect to hold, and the parts of each of them that
is a list of names (`allTheRulesHold`). `check.py` uses it when a run finds a violation.

The file is what `quint verify --backend=tlc` or `check.py --verbose` printed.
"""

import pathlib
import re
import subprocess
import sys
import tempfile

import check

TOKENS = re.compile(r'"[^"]*"|<<|>>|\|->|:>|@@|[\[\]{}(),=]|-?\d+|[A-Za-z_][A-Za-z_0-9!]*')
STATE = re.compile(r"\nState \d+: [^\n]*\n")
VARIABLE = re.compile(r"(?:^|\n)(?:/\\ )?(\w+) = (.*?)(?=\n/\\ |\Z)", re.S)
COLOURS = re.compile(r"\x1b\[[0-9;]*m")


def value_of(text):
    """A value in TLA+ as pairs: ("rec", [(name, value)]), ("map", [(key, value)]), ("set", [value]) or
    ("seq", [value]); a text with its quotes, a number or a truth value."""
    tokens, at = TOKENS.findall(text), 0

    def take(expected=None):
        nonlocal at
        token = tokens[at]
        if expected is not None and token != expected:
            raise ValueError(f"{expected} expected at {' '.join(tokens[at - 5:at + 5])}")
        at += 1
        return token

    def listed(end):
        found = []
        while tokens[at] != end:
            found.append(value())
            if tokens[at] == ",":
                take()
        take(end)
        return found

    def value():
        first = one()
        if at == len(tokens) or tokens[at] != ":>":
            return first
        take()
        pairs = [(first, one())]
        while at < len(tokens) and tokens[at] == "@@":
            take()
            key = one()
            take(":>")
            pairs.append((key, one()))
        return ("map", pairs)

    def one():
        token = take()
        if token == "(":
            inner = value()
            take(")")
            return inner
        if token == "[":
            fields = []
            while tokens[at] != "]":
                name = take()
                take("|->")
                fields.append((name, value()))
                if tokens[at] == ",":
                    take()
            take("]")
            return ("rec", fields)
        if token == "{":
            return ("set", listed("}"))
        if token == "<<":
            return ("seq", listed(">>"))
        if token in ("TRUE", "FALSE"):
            return token == "TRUE"
        return token if token.startswith('"') else int(token)

    return value()


def in_quint(value):
    if isinstance(value, bool):
        return str(value).lower()
    if not isinstance(value, tuple):
        return str(value)
    kind, items = value
    if kind == "rec":
        return "{ " + ", ".join(f"{name}: {in_quint(it)}" for name, it in items) + " }"
    if kind == "map":
        return "Map(" + ", ".join(f"{in_quint(key)} -> {in_quint(it)}" for key, it in items) + ")"
    inner = ", ".join(map(in_quint, items))
    if kind == "set":
        return f"Set({inner})"
    # TLA+ has one form for a tuple and a list. In these models a tuple is a connection or a port: two or
    # three numbers.
    is_tuple = len(items) in (2, 3) and all(type(it) is int for it in items)
    return f"({inner})" if is_tuple else f"[{inner}]"


def states_in(output):
    """The states of the trace, each as [(name of the variable in TLA+, value)]."""
    return [
        [(name, value_of(text)) for name, text in VARIABLE.findall(state.split("\n\n")[0])]
        for state in STATE.split(COLOURS.sub("", output))[1:]
    ]


def steps_of(states):
    """One line for each step, with the values that change."""

    def flat(path, value, into):
        if isinstance(value, tuple) and value[0] in ("rec", "map"):
            for key, it in value[1]:
                flat(f"{path}.{key}" if value[0] == "rec" else f"{path}[{in_quint(key)}]", it, into)
        else:
            into[path] = in_quint(value)

    lines, before = [], None
    for number, state in enumerate(states, start=1):
        now = {}
        for name, value in state:
            flat(name.split("_")[-1], value, now)
        if before is not None:
            changes = [f"{path}: {before.get(path, '-')} -> {it}" for path, it in now.items() if before.get(path) != it]
            lines.append(f"{number}  " + "; ".join(changes or ["nothing"]))
        before = now
    return lines


def parts_of(path, prop):
    """The names that a property joins with `and { .. }`, or none when it is not such a list."""
    body = re.search(rf"^  val {re.escape(prop)}\b[^\n]*= and \{{\n(.*?)^  \}}", path.read_text(), re.M | re.S)
    if not body:
        return []
    names = [name.strip() for name in re.sub(r"//[^\n]*", "", body[1]).replace("\n", " ").split(",") if name.strip()]
    return names if all(re.fullmatch(r"\w+", name) for name in names) else []


def broken_at_the_end(quint, path, instance, props, states):
    """Which of `props` do not hold in the last state, or None when the simulator gives no answer."""

    def add(file, lines):
        # Into the model itself: an instance does not see what the model imports under another name.
        text = file.read_text()
        end = text.index("\n}", text.index(f"module {file.stem} {{"))
        file.write_text(text[:end] + "\n  " + "\n  ".join(lines) + text[end:])

    with tempfile.TemporaryDirectory(prefix="drasi-spec-") as cwd:
        folder = pathlib.Path(cwd)
        for model in check.models():
            text = check.only_instance(model.read_text(), instance if model == path else None)
            (folder / model.name).write_text(text)
        main = folder / path.name
        sets, keeps = [], []
        for name, value in states[-1]:
            # `unit_flow_ways_unit_flow_U_unit_change_L_s` is the variable `s` of what `unit_change` imports
            # as `L`, and `unit_flow` imports `unit_change` as `U`.
            words = name.split("_")
            aliases, variable = [word for word in words[:-1] if re.fullmatch("[A-Z]", word)], words[-1]
            if len(aliases) == 2:
                outer, inner = aliases
                model = re.search(rf'\) as {outer} from "\./(\w+)"', main.read_text())[1]
                its = f"{inner}::{variable}"
                add(folder / f"{model}.qnt", [
                    f"action q_sets_{variable}(it) = {its}' = it",
                    f"action q_keeps_{variable} = {its}' = {its}",
                ])
                sets.append(f"{outer}::q_sets_{variable}({in_quint(value)})")
                keeps.append(f"{outer}::q_keeps_{variable}")
            else:
                its = "::".join(aliases + [variable])
                sets.append(f"{its}' = {in_quint(value)}")
                keeps.append(f"{its}' = {its}")
        add(main, [
            "action q_last_state = all { " + ", ".join(sets) + " }",
            "action q_stays = all { " + ", ".join(keeps) + " }",
        ])
        answer = subprocess.run(
            [quint, "run", str(main), f"--main={instance}", "--init=q_last_state", "--step=q_stays",
             "--max-steps=1", "--max-samples=1", "--invariants", *props],
            cwd=cwd, capture_output=True, text=True, check=False,
        )
    output = COLOURS.sub("", answer.stdout + answer.stderr)
    if "[ok]" in output:
        return []
    broken = re.findall(r"^\s*❌ (\w+)$", output, re.M)
    return broken or None


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    instance, output = sys.argv[1], pathlib.Path(sys.argv[2]).read_text()
    checks = [it for path in check.models() for it in check.checks_in(path) if it.instance == instance]
    states = states_in(output)
    if not checks or not states:
        sys.exit("no such instance, or no trace in the file")
    print("\n".join(steps_of(states)))
    path, quint = checks[0].path, check.find_quint(None)
    props = sys.argv[3:] or [it.prop for it in checks if it.kind == "invariant" and it.expect == "holds"]
    broken = broken_at_the_end(quint, path, instance, props, states)
    if broken is None:
        sys.exit("the simulator gives no answer")
    for prop in broken:
        parts = parts_of(path, prop)
        its = broken_at_the_end(quint, path, instance, parts, states) if parts else None
        print(f"broken: {prop}" + (f", by {', '.join(its)}" if its else ""))
    if not broken:
        print("none of them is broken in the last state")
    return 0


if __name__ == "__main__":
    sys.exit(main())
