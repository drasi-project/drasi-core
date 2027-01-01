#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Check DrasiLib's formal models.

Typechecks every Quint model in this directory, then runs the checks that each
model declares, with TLC. A model declares a check on a comment line:

    // check: <instance> <invariant|temporal> <property> <holds|violated>

`holds` means TLC must explore every reachable state of the instance without
finding a violation. `violated` means TLC must find a counterexample: either a
known defect that the instance reproduces, or a witness showing that a
property is not vacuous. Text after the expectation is a note.

The invariants that an instance must hold are checked together, in one run of
the model checker, and so are the whole-run (`temporal`) checks that it must
hold. TLC does not say which of them a run has found violated. For invariants
`trace.py` evaluates each one on the last state of the trace, and those that
hold there are checked again, together. When a run of whole-run checks finds a
violation, and when a run ends with an error or at the time limit, each of its
checks is checked again on its own. Every other check has a run of its own.
Each line of the report gives the states and time of the run that decided the
check. For a violated invariant that had to hold the report shows what each
step of the trace changes.

A run of the model checker reads copies of the models that hold only the
instance it checks. An instance is a module that holds one import with
constants and nothing else. The other instances are left out of the copies:
Quint translates every instance of a file, and of the files it imports, for
each run, and a model with many instances is then slow to translate, or too
large. The typecheck reads the models as they are.

Requires Quint 0.35.0 (`npm install -g @informalsystems/quint@0.35.0`) and a
JDK 17 or later, which TLC runs on. Pass `--quint` or set `QUINT` to use a
Quint that is not on the PATH.
"""

import argparse
import concurrent.futures
import dataclasses
import itertools
import os
import pathlib
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

SPEC_DIR = pathlib.Path(__file__).resolve().parent
CHECK = re.compile(
    r"^\s*//\s*check:\s+(?P<instance>\S+)\s+(?P<kind>invariant|temporal)\s+"
    r"(?P<prop>\S+)\s+(?P<expect>holds|violated)\b(?P<note>.*)$"
)
STATES = re.compile(r"(\d+) distinct states? found")
VIOLATION = re.compile(r"\[violation\]|is violated|was violated|found a counterexample")


@dataclasses.dataclass(frozen=True)
class Check:
    path: pathlib.Path
    line: int
    instance: str
    kind: str
    prop: str
    expect: str
    note: str

    @property
    def name(self):
        return f"{self.path.name}:{self.line} {self.instance} {self.kind} {self.prop}"


@dataclasses.dataclass(frozen=True)
class Result:
    actual: str
    states: str
    seconds: float
    output: str


@dataclasses.dataclass
class Outcome:
    check: Check
    result: Result

    @property
    def passed(self):
        return self.result.actual == self.check.expect


def find_quint(explicit):
    candidate = explicit or os.environ.get("QUINT") or shutil.which("quint")
    if not candidate:
        sys.exit(
            "quint was not found: install it with "
            "`npm install -g @informalsystems/quint@0.35.0`, or pass --quint"
        )
    return candidate


def models():
    return sorted(SPEC_DIR.glob("*.qnt"))


def checks_in(path):
    found = []
    for number, text in enumerate(path.read_text().splitlines(), start=1):
        match = CHECK.match(text)
        if match:
            found.append(
                Check(
                    path=path,
                    line=number,
                    instance=match["instance"],
                    kind=match["kind"],
                    prop=match["prop"],
                    expect=match["expect"],
                    note=match["note"].strip(" -"),
                )
            )
    return found


MODULE = re.compile(r"^module (\w+) \{\n(.*?)^\}\n", re.M | re.S)
PLAIN_IMPORT = re.compile(r'^\s*import [\w:]+\.\*(?: from "[^"]+")?\s*$')
IMPORT_WITH_CONSTANTS = re.compile(r'^\s*import \w+\(.*\)\.\*(?: from "[^"]+")?\s*$', re.S)


def is_instance(body):
    """Whether the body of a module is one import with constants and nothing
    else, apart from comments and imports of whole modules."""
    lines = [
        line
        for line in body.splitlines()
        if line.strip() and not line.strip().startswith("//") and not PLAIN_IMPORT.match(line)
    ]
    return bool(lines) and IMPORT_WITH_CONSTANTS.match("\n".join(lines)) is not None


def only_instance(text, instance):
    """The model with every instance left out but the named one. Every other
    module is kept as it is."""

    def keep(match):
        return match.group(0) if match.group(1) == instance or not is_instance(match.group(2)) else ""

    return MODULE.sub(keep, text)


def typecheck(quint, path):
    proc = subprocess.run(
        [quint, "typecheck", str(path)], capture_output=True, text=True, check=False
    )
    return proc.returncode == 0, proc.stdout + proc.stderr


def plan(checks):
    """One model checker run for the invariants each instance must hold, one
    for the whole-run checks it must hold, and one for every other check.
    Runs that explore every state go first."""
    runs = []
    batches = {}
    for check in checks:
        if check.expect == "holds":
            key = (check.path, check.instance, check.kind)
            if key not in batches:
                batches[key] = []
                runs.append(batches[key])
            batches[key].append(check)
        else:
            runs.append([check])
    runs.sort(key=lambda run: run[0].expect != "holds")
    return [tuple(run) for run in runs]


def stop_groups(procs):
    """Stops the process groups of runs: Quint, and the Apalache server and
    TLC it starts. They are given a moment to exit cleanly."""

    def send(sig):
        for proc in procs:
            try:
                os.killpg(proc.pid, sig)
            except (ProcessLookupError, PermissionError):
                pass

    def alive(proc):
        proc.poll()
        try:
            os.killpg(proc.pid, 0)
        except ProcessLookupError:
            return False
        except PermissionError:
            # macOS answers this when every process of the group has ended
            # and one of them is not collected yet.
            return False
        return True

    send(signal.SIGTERM)
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        procs = [proc for proc in procs if alive(proc)]
        if not procs:
            return
        time.sleep(0.1)
    send(signal.SIGKILL)


class Processes:
    """The runs in progress. Each runs in a process group of its own, so that a
    run that times out or is interrupted leaves no Apalache server behind."""

    def __init__(self):
        self.lock = threading.Lock()
        self.running = set()
        self.stopped = False

    def start(self, command, cwd):
        with self.lock:
            if self.stopped:
                return None
            proc = subprocess.Popen(
                command,
                cwd=cwd,
                # Apalache's launcher makes a directory with mktemp each time
                # it starts and never removes it. Where mktemp honors TMPDIR,
                # the run's own directory, removed after the run, takes it;
                # elsewhere remove_server_directories does.
                env=dict(os.environ, TMPDIR=cwd),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                start_new_session=True,
            )
            self.running.add(proc)
            return proc

    def finish(self, proc):
        with self.lock:
            self.running.discard(proc)

    def stop(self):
        with self.lock:
            self.stopped = True
            running = list(self.running)
        stop_groups(running)


def run_model_checker(quint, run, timeout, ports, processes):
    """Runs TLC once, on checks of one instance and kind."""
    first = run[0]
    started = time.monotonic()
    # Each concurrent run needs its own Apalache server, which translates the
    # model for TLC, and Quint and TLC write working files into the current
    # directory.
    port = ports.get()
    try:
        with tempfile.TemporaryDirectory(prefix="drasi-spec-") as cwd:
            # A model can import another, so the run gets a copy of each.
            for path in models():
                kept = first.instance if path == first.path else None
                (pathlib.Path(cwd) / path.name).write_text(only_instance(path.read_text(), kept))
            command = [
                quint,
                "verify",
                "--backend=tlc",
                f"--server-endpoint=localhost:{port}",
                f"--main={first.instance}",
                f"--{first.kind}={','.join(check.prop for check in run)}",
                str(pathlib.Path(cwd) / first.path.name),
            ]
            proc = processes.start(command, cwd)
            if proc is None:
                return Result("stopped", "-", 0.0, "")
            try:
                output, _ = proc.communicate(timeout=timeout)
                if proc.returncode == 0 and "[ok]" in output:
                    actual = "holds"
                elif VIOLATION.search(output):
                    actual = "violated"
                else:
                    actual = "error"
            except subprocess.TimeoutExpired:
                stop_groups([proc])
                try:
                    output, _ = proc.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    output = ""
                output = f"timed out after {timeout} s\n{output}"
                actual = "timeout"
            finally:
                processes.finish(proc)
    finally:
        ports.put(port)
    states = STATES.findall(output)
    return Result(
        actual=actual,
        states=states[-1] if states else "-",
        seconds=time.monotonic() - started,
        output=output,
    )


def server_directories():
    """The directories Apalache's launcher made in the temporary folder, one
    for each server it started. macOS's mktemp puts them there whatever
    TMPDIR says."""
    return set(pathlib.Path(tempfile.gettempdir()).glob("SANYXXXXXXXXXX.*"))


def remove_server_directories(before):
    """Removes the empty directories that the runs' servers left behind,
    keeping any that a running process still uses."""
    in_use = subprocess.run(
        ["ps", "-A", "-ww", "-o", "args="], capture_output=True, text=True, check=False
    ).stdout
    for path in server_directories() - before:
        if path.name in in_use:
            continue
        try:
            path.rmdir()
        except OSError:
            pass


def interrupted(signum, frame):
    raise KeyboardInterrupt


def broken_in(quint, batch, output):
    """The properties of `batch` that the last state of the trace breaks. None: it could not be told."""
    import trace  # it imports this module

    try:
        states = trace.states_in(output)
        props = [check.prop for check in batch]
        return trace.broken_at_the_end(quint, batch[0].path, batch[0].instance, props, states) if states else None
    except (ValueError, IndexError, TypeError, KeyError) as error:
        print(f"the trace of {batch[0].instance} could not be read: {error!r}", file=sys.stderr)
        return None


def story_of(quint, check, output):
    """What each step of a trace changes, and which parts of the property its last state breaks."""
    import trace

    try:
        lines = trace.steps_of(trace.states_in(output))
    except (ValueError, IndexError) as error:
        return [f"the trace could not be read: {error!r}"]
    parts = trace.parts_of(check.path, check.prop)
    its = broken_in(quint, [dataclasses.replace(check, prop=part) for part in parts], output) if parts else None
    return lines + ([f"broken: {', '.join(its)}"] if its else [])


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--quint", help="the quint executable")
    parser.add_argument("--filter", default="", help="run only checks whose name contains this text")
    parser.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 1))
    parser.add_argument("--timeout", type=int, default=900, help="seconds for each run of the model checker")
    parser.add_argument(
        "--port",
        type=int,
        default=8830,
        help="first port of the Apalache servers; each concurrent run uses the next one",
    )
    parser.add_argument("--list", action="store_true", help="list the checks and exit")
    parser.add_argument("--verbose", action="store_true", help="print the output of every check that fails")
    parser.add_argument(
        "--progress", action="store_true",
        help="print a line on stderr when a run of the model checker ends; the report is not changed",
    )
    args = parser.parse_args()

    files = models()
    if not files:
        sys.exit(f"no models in {SPEC_DIR}")
    checks = [check for path in files for check in checks_in(path) if args.filter in check.name]
    if args.list:
        for check in checks:
            print(f"{check.name} {check.expect}" + (f" ({check.note})" if check.note else ""))
        return 0

    quint = find_quint(args.quint)
    if not shutil.which("java") and not os.environ.get("JAVA_HOME"):
        sys.exit("TLC needs a JDK 17 or later: put java on the PATH or set JAVA_HOME")

    failed = False
    for path in files:
        if args.filter and not any(check.path == path for check in checks):
            continue
        ok, output = typecheck(quint, path)
        if not ok:
            failed = True
            print(f"TYPECHECK FAILED {path.name}\n{output}")
    if failed:
        return 1
    if not checks:
        sys.exit("no checks match")

    jobs = max(1, args.jobs)
    ports = queue.Queue()
    for slot in range(jobs):
        ports.put(args.port + slot)
    processes = Processes()
    signal.signal(signal.SIGTERM, interrupted)

    count = itertools.count()

    def run(batch):
        next(count)
        result = run_model_checker(quint, batch, args.timeout, ports, processes)
        if args.progress:
            names = batch[0].name if len(batch) == 1 else f"{batch[0].name} and {len(batch) - 1} more"
            print(f"run ended: {result.actual:<8} {result.seconds:7.1f} s  {names}", file=sys.stderr, flush=True)
        return result

    def decide(batch):
        """The results of the checks of one run, with the runs that it takes to tell them apart."""
        decided = {}
        while batch:
            result = run(batch)
            if len(batch) == 1 or result.actual in ("holds", "stopped"):
                decided.update((check, result) for check in batch)
                break
            is_trace = result.actual == "violated" and batch[0].kind == "invariant"
            broken = broken_in(quint, batch, result.output) if is_trace else None
            if not broken:
                decided.update((check, run((check,))) for check in batch)
                break
            decided.update((check, result) for check in batch if check.prop in broken)
            batch = tuple(check for check in batch if check.prop not in broken)
        return decided

    started = time.monotonic()
    runs = plan(checks)
    results = {}
    directories = server_directories()
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=jobs)
    try:
        for decided in pool.map(decide, runs):
            results.update(decided)
    except KeyboardInterrupt:
        processes.stop()
        pool.shutdown(wait=True, cancel_futures=True)
        print("\ninterrupted", file=sys.stderr)
        return 130
    finally:
        pool.shutdown()
        remove_server_directories(directories)
    elapsed = time.monotonic() - started

    outcomes = [Outcome(check, results[check]) for check in checks]
    width = max(len(outcome.check.name) for outcome in outcomes)
    for outcome in outcomes:
        verdict = "PASS" if outcome.passed else "FAIL"
        result = outcome.result
        print(
            f"{verdict}  {outcome.check.name:<{width}}  expected {outcome.check.expect:<8} "
            f"got {result.actual:<8} states {result.states:>8}  {result.seconds:6.1f} s"
        )
    failures = [outcome for outcome in outcomes if not outcome.passed]
    for outcome in failures:
        check, result = outcome.check, outcome.result
        if result.actual == "violated" and check.kind == "invariant":
            print(f"\n==== {check.name}\n" + "\n".join(story_of(quint, check, result.output)))
        if args.verbose:
            print(f"\n==== {check.name}, the whole output\n{result.output}")
    count = next(count)
    print(
        f"\n{len(outcomes) - len(failures)} of {len(outcomes)} checks as expected, "
        f"in {count} run{'' if count == 1 else 's'} of the model checker "
        f"({int(elapsed // 60)} min {int(elapsed % 60)} s)"
    )
    if failures and not args.verbose:
        print("Rerun with --verbose to see the output of the failed checks.")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
