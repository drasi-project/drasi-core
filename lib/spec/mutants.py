#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Show that each rule of a model is needed.

A model in this folder has no switch that turns a rule off. This script takes
a rule away outside the model: for each entry of a list it writes a copy of
the model with one piece of text replaced, and runs one check on the copy
with TLC. The model itself is never changed. A model can import another, so
the copy stands beside a copy of every other model.

    python3 mutants.py mcg          # mcg.qnt with mutants/mcg.json

An entry of the list has:

    rule      the id of the rule in the model's cover comment
    find      the exact text to replace; it must occur exactly once
    replace   the text that takes its place
    more      optional: a list of further {find, replace} pairs, for a change
              that touches two places
    instance  the instance to check
    file      optional: the model that holds the instance, when it is another
              model than the changed one (a model that imports it)
    property  the property that is expected to fail
    kind      "invariant" (the default) or "temporal"
    lost      optional, true: the property is a witness, which the unchanged
              model violates. The change is noticed when the witness is no
              longer violated, as `check.py` then reports. Use it only when
              the changed model can do nothing that the model cannot.
    note      what the changed model does, in a few words

The result for each entry is one of:

    fails as expected   the property is violated in the changed model
    still holds         the property holds in the changed model: the rule is
                        not needed, or a property is missing
    error               the text was not found exactly once, the changed
                        model did not typecheck, or the run ended in another way

Requires Quint 0.35.0 and a JDK 17 or later, as `check.py` does.
"""

import argparse
import concurrent.futures
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time

from check import only_instance   # a run reads only the instance that it checks

HERE = pathlib.Path(__file__).resolve().parent
SPEC = HERE                         # the models
TESTS = HERE / "mutants"            # the lists of broken-rule tests
# TLC says "is equal to FALSE" for a property that depends on no state.
VIOLATION = re.compile(r"\[violation\]|is violated|was violated|found a counterexample|The invariant of \w+ is equal to FALSE")


def run_one(index, entry, model_path, text, args):
    label = f"{entry['rule']:<5} {entry['instance']:<20} {entry['property']}"
    edits = [(entry["find"], entry["replace"])] + [(e["find"], e["replace"]) for e in entry.get("more", [])]
    for find, _ in edits:
        count = text.count(find)
        if count != 1:
            return index, "error", label, f"the text to find occurs {count} times", 0.0
    work = pathlib.Path(tempfile.mkdtemp(prefix="mutant-"))
    started = time.monotonic()
    try:
        changed = text
        for find, replace in edits:
            changed = changed.replace(find, replace)
        checked = entry.get("file", model_path.name)
        for path in sorted(SPEC.glob("*.qnt")):
            body = changed if path.name == model_path.name else path.read_text()
            kept = entry["instance"] if path.name == checked else None
            (work / path.name).write_text(only_instance(body, kept))
        copy = work / checked
        command = [
            args.quint, "verify", "--backend=tlc",
            f"--server-endpoint=localhost:{args.port + index}",
            f"--main={entry['instance']}",
            f"--{entry.get('kind', 'invariant')}={entry['property']}",
            str(copy),
        ]
        try:
            done = subprocess.run(command, cwd=work, capture_output=True, text=True, timeout=args.timeout)
        except subprocess.TimeoutExpired:
            return index, "error", label, f"no result in {args.timeout} s", time.monotonic() - started
        output = done.stdout + done.stderr
        lost = entry.get("lost", False)
        if VIOLATION.search(output):
            result, detail = ("still holds", "the witness is still found") if lost else ("fails as expected", "")
        elif done.returncode == 0 and "[ok]" in output:
            result, detail = ("fails as expected", "the witness is lost") if lost else ("still holds", "")
        else:
            lines = [line for line in output.splitlines() if "rror" in line and "protobuf" not in line]
            result, detail = "error", (lines[0][:160] if lines else f"exit code {done.returncode}")
        return index, result, label, detail, time.monotonic() - started
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("model", help="the name of the model: mcg for mcg.qnt and mutants/mcg.json")
    parser.add_argument("--filter", default="", help="run only the entries whose rule, instance or property contains this text")
    parser.add_argument("--jobs", type=int, default=min(6, os.cpu_count() or 1))
    parser.add_argument("--timeout", type=int, default=300, help="seconds for one run")
    parser.add_argument("--port", type=int, default=9700, help="the first port; each entry uses its own")
    parser.add_argument("--quint", default=os.environ.get("QUINT", "quint"))
    args = parser.parse_args()

    model_path = SPEC / f"{args.model}.qnt"
    text = model_path.read_text()
    entries = json.loads((TESTS / f"{args.model}.json").read_text())
    chosen = [
        (i, e) for i, e in enumerate(entries)
        if args.filter in f"{e['rule']} {e['instance']} {e['property']}"
    ]
    started = time.monotonic()
    results = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = [pool.submit(run_one, i, e, model_path, text, args) for i, e in chosen]
        for future in concurrent.futures.as_completed(futures):
            index, result, label, detail, seconds = future.result()
            results[index] = result
            note = entries[index].get("note", "")
            print(f"{result:<18} {label:<95} {seconds:5.1f} s  {note}" + (f"  [{detail}]" if detail else ""), flush=True)
    total = time.monotonic() - started
    failed = sum(1 for r in results.values() if r == "fails as expected")
    held = sum(1 for r in results.values() if r == "still holds")
    errors = sum(1 for r in results.values() if r == "error")
    print(
        f"{failed} of {len(results)} changed models fail as expected, {held} still hold, {errors} errors "
        f"({int(total // 60)} min {int(total % 60)} s)"
    )
    return 0 if failed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
