#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Time every build, test and model check of the overhaul, and watch the machine.

The overhaul plan (plan.md, beside this file) says to run each cargo, make,
nextest and model-check command through this script. It keeps one log for
the machine, so that slow work shows at once and with numbers.

    python3 timed.py --label lib-check -- cargo check -p drasi-lib
    python3 timed.py --label lib-check --baseline -- cargo check -p drasi-lib
    python3 timed.py --snapshot
    python3 timed.py --report
    python3 timed.py --report --since 6

- A run: the command runs as it is, with its own output. One line goes to the
  log: the time, the label, the seconds of wall time, the seconds of
  processor time (user and system, of the command and everything that it
  started), the processor share (processor time divided by wall time), the
  largest memory of one process, the exit code and the command. The exit
  code of the command is the exit code of this script. On macOS the command
  and everything that it starts step back behind the system (`stepping_back`).
- `--baseline` marks the run as the reference for its label. Later runs with
  the same label are compared with the last baseline.
- A warning is printed, and logged, when a run of a minute or more used less
  processor time than half its wall time (it waited more than it worked),
  and when a run took more than twice its baseline. When the machine is full
  (a load above one and a half for each processor) it is only a note, because
  then a run can have waited for a processor.
- Each run prints the number of files in `debug/deps` of the build folder
  (`CARGO_TARGET_DIR`, else `target`), and warns above 400,000: every start
  of a compiler reads that whole list (plan.md, section 4.4).
- `--snapshot` logs the state of the machine: processors, load, memory, free
  disk space and the processes that use the most processor time.
- `--report` sums the log: for each label the number of runs, the total and
  the median wall time, the baseline, the slowest run, and every warning.
  `--since N` reads only the last N hours.

The log is `timings.tsv` in the folder that the environment variable
`DRASI_OVERHAUL_LOG_DIR` names, or in `~/.drasi-overhaul`. It is never in
the repository. The script needs Python 3.8 or later and nothing else.
"""

import argparse
import datetime
import os
import pathlib
import platform
import shutil
import statistics
import subprocess
import sys
import time

try:
    import resource
except ImportError:  # no processor times on a system without this module
    resource = None

LOG_DIR = pathlib.Path(os.environ.get("DRASI_OVERHAUL_LOG_DIR") or pathlib.Path.home() / ".drasi-overhaul")
LOG = LOG_DIR / "timings.tsv"
FIELDS = ("when", "kind", "label", "wall_s", "cpu_s", "cpu_share", "max_rss_mb", "exit", "who", "where", "what")
LONG_RUN = 60.0         # seconds: a shorter run gets no warning for waiting
LOW_SHARE = 0.5         # processor seconds for each second of wall time
SLOW_FACTOR = 2.0       # times the baseline
FULL = 1.5              # the load for each processor from which the machine is full
FILES_LIMIT = 400_000   # files in debug/deps of the build folder


def now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def append(kind, label, wall="", cpu="", share="", rss="", code="", what=""):
    LOG_DIR.mkdir(parents=True, exist_ok=True)
    new = not LOG.exists()
    who = os.environ.get("DRASI_OVERHAUL_AGENT", "")
    what = " ".join(str(what).split())
    with LOG.open("a", encoding="utf-8") as log:
        if new:
            log.write("\t".join(FIELDS) + "\n")
        log.write("\t".join(str(v) for v in (now(), kind, label, wall, cpu, share, rss, code, who, os.getcwd(), what)) + "\n")


def rows(since_hours=None):
    if not LOG.exists():
        return []
    found = []
    limit = None
    if since_hours is not None:
        limit = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(hours=since_hours)
    for line in LOG.read_text(encoding="utf-8").splitlines()[1:]:
        parts = line.split("\t")
        if len(parts) != len(FIELDS):
            continue
        row = dict(zip(FIELDS, parts))
        if limit is not None:
            when = datetime.datetime.strptime(row["when"], "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=datetime.timezone.utc)
            if when < limit:
                continue
        found.append(row)
    return found


def baseline_of(label):
    """The wall time of the last baseline run of a label, or None."""
    last = None
    for row in rows():
        if row["kind"] == "baseline" and row["label"] == label and row["exit"] == "0":
            last = float(row["wall_s"])
    return last


def build_files():
    """The number of files in debug/deps of the build folder, counted to one above the limit, or None."""
    folder = os.path.join(os.environ.get("CARGO_TARGET_DIR") or "target", "debug", "deps")
    count = 0
    try:
        with os.scandir(folder) as entries:
            for _ in entries:
                count += 1
                if count > FILES_LIMIT:
                    break
    except OSError:
        return None
    return count


def stepping_back(command):
    """The command in the class `utility` of macOS, which its children inherit.

    While programs of the normal class keep every processor of a Mac busy, each rename of a file takes one second
    instead of 10 ms, in every folder, and cargo and the stores of the tests rename all the time. So builds wait more
    than they work, and a `stop` misses its limit of 5 s. Work of this class can fill the machine, and a rename stays
    fast. `nice` does not help. Measured on 2027-01-01 (START-HERE.md, section 4).
    """
    tool = shutil.which("taskpolicy") if sys.platform == "darwin" else None
    return [tool, "-c", "utility", *command] if tool else list(command)


def run(label, command, baseline):
    if not shutil.which(command[0]):
        print(f"timed: no such command: {command[0]}", file=sys.stderr)
        return 127
    before = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
    started = time.monotonic()
    try:
        code = subprocess.call(stepping_back(command))
    except KeyboardInterrupt:
        code = 130
    wall = time.monotonic() - started
    cpu = share = rss = ""
    if resource:
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
        share = cpu / wall if wall > 0 else 0.0
        # The largest memory of one child process: bytes on macOS, kilobytes elsewhere.
        rss = after.ru_maxrss / (1024 * 1024 if sys.platform == "darwin" else 1024)
    reference = None if baseline else baseline_of(label)
    warnings, notes = [], []
    if resource and wall >= LONG_RUN and share < LOW_SHARE:
        warnings.append(f"it waited more than it worked: {cpu:.0f} s of processor time in {wall:.0f} s of wall time")
    if reference and wall > SLOW_FACTOR * reference and wall >= 10:
        warnings.append(f"it took {wall / reference:.1f} times its baseline of {reference:.0f} s")
    cores = os.cpu_count() or 1
    load = max(os.getloadavg()[:2]) if hasattr(os, "getloadavg") else 0.0
    if load > FULL * cores:
        warnings, notes = [], warnings
    files = build_files()
    if files is not None and files > FILES_LIMIT:
        warnings.append(f"the build folder has more than {FILES_LIMIT} files in debug/deps, and every start of a compiler "
                        "reads that list: move the folder away, delete it and take a new one")
    text = " ".join(command)
    append("baseline" if baseline else "run", label, f"{wall:.1f}",
           f"{cpu:.1f}" if resource else "", f"{share:.2f}" if resource else "", f"{rss:.0f}" if resource else "", code, text)
    summary = f"timed: {label}: {wall:.1f} s wall"
    if resource:
        summary += f", {cpu:.1f} s processor (share {share:.2f}), {rss:.0f} MB"
    if reference:
        summary += f", baseline {reference:.1f} s"
    if files:
        summary += f", {'more than ' + str(FILES_LIMIT) if files > FILES_LIMIT else files} build files"
    print(summary + f", exit {code}", file=sys.stderr)
    for warning in warnings:
        append("warning", label, f"{wall:.1f}", what=warning)
        print(f"timed: WARNING: {label}: {warning}. Find the cause before the next run (plan.md, section 4).", file=sys.stderr)
    for note in notes:
        append("note", label, f"{wall:.1f}", what=note)
        print(f"timed: note: {label}: {note}. The machine is full: load {load:.0f} on {cores} processors. No reason to stop.", file=sys.stderr)
    return code


def output_of(command):
    try:
        return subprocess.run(command, capture_output=True, text=True, timeout=20).stdout
    except (OSError, subprocess.SubprocessError):
        return ""


def snapshot():
    cores = os.cpu_count() or 0
    lines = [f"machine: {platform.system()} {platform.release()} {platform.machine()}, {cores} processors"]
    try:
        one, five, fifteen = os.getloadavg()
        note = "  (above the number of processors: too much runs at once)" if one > cores else ""
        lines.append(f"load: {one:.1f} {five:.1f} {fifteen:.1f}{note}")
    except (AttributeError, OSError):
        one = None
    if sys.platform == "darwin":
        total = output_of(["sysctl", "-n", "hw.memsize"]).strip()
        pressure = [line.strip() for line in output_of(["memory_pressure"]).splitlines() if "free percentage" in line]
        lines.append(f"memory: {int(total) / 2**30:.0f} GB" + (f", {pressure[0]}" if pressure else "") if total else "memory: not read")
        top = output_of(["ps", "-Ao", "pcpu,pmem,comm", "-r"]).splitlines()[1:7]
    else:
        meminfo = dict(line.split(":", 1) for line in output_of(["cat", "/proc/meminfo"]).splitlines() if ":" in line)
        if meminfo:
            total = int(meminfo["MemTotal"].split()[0]) / 2**20
            free = int(meminfo.get("MemAvailable", "0 kB").split()[0]) / 2**20
            swap = (int(meminfo.get("SwapTotal", "0 kB").split()[0]) - int(meminfo.get("SwapFree", "0 kB").split()[0])) / 2**20
            lines.append(f"memory: {total:.0f} GB, {free:.0f} GB available, {swap:.1f} GB of swap in use")
        top = output_of(["ps", "-eo", "pcpu,pmem,comm", "--sort=-pcpu"]).splitlines()[1:7]
    disk = shutil.disk_usage(os.getcwd())
    lines.append(f"disk here: {disk.free / 2**30:.0f} GB free of {disk.total / 2**30:.0f} GB")
    lines.append("most processor time now:")
    lines.extend("  " + " ".join(line.split()) for line in top)
    for line in lines:
        print(line)
    append("snapshot", "machine", what=" | ".join(lines))
    return 0


def report(since_hours):
    found = rows(since_hours)
    if not found:
        print(f"timed: no lines in {LOG}")
        return 0
    runs = [row for row in found if row["kind"] in ("run", "baseline")]
    labels = {}
    for row in runs:
        labels.setdefault(row["label"], []).append(row)
    total = sum(float(row["wall_s"]) for row in runs)
    scope = f"the last {since_hours:g} hours" if since_hours is not None else "the whole log"
    print(f"{LOG}: {len(runs)} runs, {total / 60:.1f} minutes of wall time, {scope}")
    print(f"{'label':<28} {'runs':>4} {'total min':>9} {'median s':>8} {'baseline s':>10} {'slowest s':>9} {'share':>5}")
    for label, group in sorted(labels.items(), key=lambda item: -sum(float(row["wall_s"]) for row in item[1])):
        walls = [float(row["wall_s"]) for row in group]
        shares = [float(row["cpu_share"]) for row in group if row["cpu_share"]]
        reference = baseline_of(label)
        print(f"{label[:28]:<28} {len(group):>4} {sum(walls) / 60:>9.1f} {statistics.median(walls):>8.1f} "
              f"{(f'{reference:.1f}' if reference else '-'):>10} {max(walls):>9.1f} "
              f"{(f'{statistics.median(shares):.2f}' if shares else '-'):>5}")
    failed = [row for row in runs if row["exit"] not in ("0", "")]
    print(f"runs that did not exit with 0: {len(failed)}")
    warnings = [row for row in found if row["kind"] == "warning"]
    print(f"warnings: {len(warnings)}")
    for row in warnings[-20:]:
        print(f"  {row['when']} {row['label']}: {row['what']}")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--label", help="a short name for this kind of run, the same each time (lib-check, lib-tests, ...)")
    parser.add_argument("--baseline", action="store_true", help="this run is the reference for its label")
    parser.add_argument("--snapshot", action="store_true", help="log the state of the machine")
    parser.add_argument("--report", action="store_true", help="sum the log")
    parser.add_argument("--since", type=float, metavar="HOURS", help="with --report: only the last HOURS hours")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="after `--`: the command to run")
    args = parser.parse_args()
    if args.snapshot:
        return snapshot()
    if args.report:
        return report(args.since)
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command or not args.label:
        parser.error("give --label and, after `--`, a command; or --snapshot; or --report")
    return run(args.label, command, args.baseline)


if __name__ == "__main__":
    sys.exit(main())
