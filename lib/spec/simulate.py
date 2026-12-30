#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Run the random runs that DrasiLib's formal models declare.

`check.py` tries every run of an example graph. That does not end on a graph
of more than a few components. For such a graph a model declares long random
runs on a comment line:

    // run: <instance> <property> <holds|violated> <runs> <steps>

Quint's simulator makes that many random runs of the instance, each of at
most that many steps, and tests the property in every state of every run.
`holds` means that no run may break the property. This is weaker than a
check of `check.py`: a run that was not tried can still break it. `violated`
means that a run must break it: a witness that the instance can do what the
property says never happens. Text after the numbers is a note.

A line has the same runs each time, because its seed is made from its text.
Pass `--seed` to try other runs.

Requires Quint 0.35.0, as `check.py` does. It needs no JDK.
"""

import argparse
import concurrent.futures
import dataclasses
import hashlib
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time

SPEC_DIR = pathlib.Path(__file__).resolve().parent
RUN = re.compile(
    r"^\s*//\s*run:\s+(?P<instance>\S+)\s+(?P<prop>\S+)\s+(?P<expect>holds|violated)\s+"
    r"(?P<runs>\d+)\s+(?P<steps>\d+)\b(?P<note>.*)$"
)
RATE = re.compile(r"\((\d+)ms")


@dataclasses.dataclass(frozen=True)
class Run:
    path: pathlib.Path
    line: int
    instance: str
    prop: str
    expect: str
    runs: int
    steps: int
    note: str

    @property
    def name(self):
        return f"{self.path.name}:{self.line} {self.instance} {self.prop}"

    def seed(self, extra):
        text = f"{self.path.name} {self.instance} {self.prop} {self.runs} {self.steps} {extra}"
        return "0x" + hashlib.sha256(text.encode()).hexdigest()[:16]


def runs_in(path):
    found = []
    for number, text in enumerate(path.read_text().splitlines(), start=1):
        match = RUN.match(text)
        if match:
            found.append(
                Run(
                    path=path,
                    line=number,
                    instance=match["instance"],
                    prop=match["prop"],
                    expect=match["expect"],
                    runs=int(match["runs"]),
                    steps=int(match["steps"]),
                    note=match["note"].strip(" -"),
                )
            )
    return found


def simulate(quint, run, seed, timeout):
    started = time.monotonic()
    command = [
        quint,
        "run",
        f"--main={run.instance}",
        f"--invariant={run.prop}",
        f"--max-samples={run.runs}",
        f"--max-steps={run.steps}",
        f"--seed={run.seed(seed)}",
        "--verbosity=1",
        str(run.path),
    ]
    try:
        proc = subprocess.run(command, capture_output=True, text=True, check=False, timeout=timeout)
        output = proc.stdout + proc.stderr
        if "[violation]" in output:
            actual = "violated"
        elif "[ok]" in output:
            actual = "holds"
        else:
            actual = "error"
    except subprocess.TimeoutExpired as expired:
        output = f"timed out after {timeout} s\n{expired.stdout or ''}"
        actual = "timeout"
    return actual, time.monotonic() - started, output


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--quint", help="the quint executable")
    parser.add_argument("--filter", default="", help="carry out only the lines whose name contains this text")
    parser.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 1))
    parser.add_argument("--timeout", type=int, default=3600, help="seconds for the runs of one line")
    parser.add_argument("--seed", default="", help="text that changes the runs of every line")
    parser.add_argument("--list", action="store_true", help="list the lines and exit")
    parser.add_argument("--verbose", action="store_true", help="print the output of every line that fails")
    args = parser.parse_args()

    lines = [run for path in sorted(SPEC_DIR.glob("*.qnt")) for run in runs_in(path) if args.filter in run.name]
    if args.list:
        for run in lines:
            print(f"{run.name} {run.expect} {run.runs} runs of {run.steps} steps" + (f" ({run.note})" if run.note else ""))
        return 0
    if not lines:
        sys.exit("no lines match")
    quint = args.quint or os.environ.get("QUINT") or shutil.which("quint")
    if not quint:
        sys.exit("quint was not found: install it with `npm install -g @informalsystems/quint@0.35.0`, or pass --quint")

    started = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        results = list(pool.map(lambda run: simulate(quint, run, args.seed, args.timeout), lines))
    elapsed = time.monotonic() - started

    width = max(len(run.name) for run in lines)
    failures = []
    for run, (actual, seconds, output) in zip(lines, results):
        passed = actual == run.expect
        if not passed:
            failures.append((run, output))
        print(
            f"{'PASS' if passed else 'FAIL'}  {run.name:<{width}}  expected {run.expect:<8} got {actual:<8} "
            f"{run.runs:>7} runs of {run.steps:>4} steps  {seconds:7.1f} s"
        )
    for run, output in failures:
        if args.verbose:
            print(f"\n==== {run.name} (seed {run.seed(args.seed)})\n{output}")
    print(
        f"\n{len(lines) - len(failures)} of {len(lines)} lines as expected "
        f"({int(elapsed // 60)} min {int(elapsed % 60)} s)"
    )
    if failures and not args.verbose:
        print("Rerun with --verbose to see the output of the failed lines.")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
