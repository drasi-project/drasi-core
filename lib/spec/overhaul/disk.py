#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Keep the build folders of the overhaul small, and watch the disk.

    python3 disk.py --report <build folder>...
    python3 disk.py --sweep <build folder>...
    python3 disk.py --watch --limit 50 --free 300 <build folder>...

A build folder is what `CARGO_TARGET_DIR` names. Name only folders of your own
session: the script deletes files in them.

What makes a build folder grow is the compiler's cache for each variant of a
crate (`debug/incremental`). Each other selection of packages, and each other
set of features, makes one more variant of every crate, and cargo never deletes
one. On 2026-12-31 these were 27 of 37 GB, 19 variants of `drasi-lib` alone.

- `--sweep` deletes the caches that no build has used for `--hours` (1.5), and
  the older versions of a test program when none of them was built since. It
  holds cargo's own lock meanwhile, so no build runs beside it. Nothing that is
  deleted makes cargo build anything again. When such a variant is built again
  after a change of its source, that one build takes up to a minute longer.
- `--watch` looks every five minutes. When the folders together are above
  `--limit` GB it sweeps them. It ends with an error, so that whoever started it
  hears of it, when they are above the limit still, or when less than `--free` GB
  are free on the disk.
- `--report` says the sizes, and the folders that a model check has left behind.

The script needs Python 3.8 or later and nothing else.
"""

import argparse
import fcntl
import os
import pathlib
import shutil
import sys
import tempfile
import time

GB = 1e9


def used(path):
    """The bytes that a file or a folder takes on the disk, and when it was last written."""
    total = newest = 0
    stack = [path]
    while stack:
        at = stack.pop()
        try:
            state = os.lstat(at)
            if os.path.isdir(at) and not os.path.islink(at):
                stack.extend(entry.path for entry in os.scandir(at))
            else:
                total += state.st_blocks * 512
                newest = max(newest, state.st_mtime)
        except OSError:
            continue  # a build has just deleted it
    return total, newest


def unused(folder, hours):
    """The caches, and the older test programs, that no build has used for `hours`."""
    before = time.time() - hours * 3600
    found = []
    caches = folder / "incremental"
    for entry in os.scandir(caches) if caches.is_dir() else ():
        size, newest = used(entry.path)
        if newest < before:
            found.append((entry.path, size))
    versions = {}
    programs = folder / "deps"
    for entry in os.scandir(programs) if programs.is_dir() else ():
        if "." not in entry.name and "-" in entry.name and entry.is_file():
            versions.setdefault(entry.name.rsplit("-", 1)[0], []).append(entry)
    for entries in versions.values():
        entries.sort(key=lambda entry: entry.stat().st_mtime)
        for entry in entries[:-1]:
            if entry.stat().st_mtime < before:
                found.append((entry.path, entry.stat().st_blocks * 512))
    return found


def sweep(build, hours):
    """Deletes what is unused in each profile of a build folder. Returns the freed bytes."""
    freed = 0
    for lock in sorted(build.glob("*/.cargo-lock")):
        with open(lock, "r+b") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            for path, size in unused(lock.parent, hours):
                if os.path.isdir(path):
                    shutil.rmtree(path, ignore_errors=True)
                else:
                    os.unlink(path)
                freed += size
    return freed


def free(path):
    return shutil.disk_usage(path).free


def left_behind():
    """Folders of model checks in the temporary folder. One of them can belong to a check that runs."""
    return sorted(pathlib.Path(tempfile.gettempdir()).glob("drasi-spec-*"))


def report(builds):
    total = 0
    for build in builds:
        size, _ = used(build)
        total += size
        print(f"{size / GB:6.1f} GB  {build}")
    for folder in left_behind():
        size, newest = used(folder)
        total += size
        print(f"{size / GB:6.1f} GB  {folder} (last written {(time.time() - newest) / 60:.0f} minutes ago)")
    print(f"{total / GB:6.1f} GB  together; {free(builds[0]) / GB:.0f} GB are free on the disk", flush=True)
    return total


def watch(builds, limit, least, hours, every):
    while True:
        total = sum(used(path)[0] for path in [*builds, *left_behind()])
        if total > limit * GB:
            freed = sum(sweep(build, hours) for build in builds)
            print(time.strftime("%H:%M"), f"{total / GB:.1f} GB used, {freed / GB:.1f} GB deleted", flush=True)
            total -= freed
        if total > limit * GB or free(builds[0]) < least * GB:
            report(builds)
            sys.exit(f"stop: the limit is {limit} GB for the builds, and {least} GB must stay free on the disk")
        time.sleep(every)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("builds", nargs="+", type=pathlib.Path, help="build folders of your own session")
    do = parser.add_mutually_exclusive_group(required=True)
    do.add_argument("--report", action="store_true")
    do.add_argument("--sweep", action="store_true")
    do.add_argument("--watch", action="store_true")
    parser.add_argument("--hours", type=float, default=1.5, help="what was used later than that stays")
    parser.add_argument("--limit", type=float, default=50, help="the most GB for all of them together")
    parser.add_argument("--free", type=float, default=300, help="the GB that must stay free on the disk")
    parser.add_argument("--every", type=float, default=300, help="the seconds between two looks")
    args = parser.parse_args()
    for build in args.builds:
        if not (build / "CACHEDIR.TAG").exists():
            sys.exit(f"{build} is not a build folder of cargo")
    if args.watch:
        watch(args.builds, args.limit, args.free, args.hours, args.every)
    if args.sweep:
        for build in args.builds:
            print(f"{sweep(build, args.hours) / GB:.1f} GB deleted in {build}")
    report(args.builds)


if __name__ == "__main__":
    main()
