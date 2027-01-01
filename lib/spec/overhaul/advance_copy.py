#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Brings the files of a working copy from one commit to another, and keeps what is changed there.

advance_copy.py <copy> <from commit> <to commit> [--do]
For each path that differs between the two commits: a file that the copy has unchanged gets the new
content; one that is changed in the copy is merged (three ways); one that has the new content already
stays. Without --do it only says what it would do. With a conflict it changes nothing at all.
In a copy with no branch HEAD is set to the new commit; on a branch HEAD must be there already.
"""
import os, pathlib, subprocess, sys, tempfile
copy, old, new = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
do = "--do" in sys.argv
def git(*args, text=True, check=True):
    return subprocess.run(["git", "-C", str(copy), *args], check=check, text=text, capture_output=True)
old, new = (git("rev-parse", "--verify", c + "^{commit}").stdout.strip() for c in (old, new))
branch = git("branch", "--show-current").stdout.strip()
head = git("rev-parse", "HEAD").stdout.strip()
assert head == (new if branch else old), f"HEAD is {head[:9]}"
assert not git("diff", "--cached", "--name-only", "HEAD").stdout, "something is staged"
def content(commit, path):
    shown = git("show", f"{commit}:{path}", text=False, check=False)
    return shown.stdout if shown.returncode == 0 else None
plan, conflicts = [], []
for path in git("diff", "--name-only", "--no-renames", old, new).stdout.split("\n")[:-1]:
    file = copy / path
    here = file.read_bytes() if file.exists() else None
    was, will = content(old, path), content(new, path)
    if here == will:
        plan.append(("has it", path, None))
    elif here == was:
        plan.append(("new" if was is None else "goes" if will is None else "takes", path, will))
    elif None in (here, was, will):
        conflicts.append(path)
    else:
        with tempfile.TemporaryDirectory() as folder:
            names = []
            for name, data in (("here", here), ("was", was), ("will", will)):
                p = pathlib.Path(folder, name); p.write_bytes(data); names.append(str(p))
            merged = subprocess.run(["git", "merge-file", "-p", *names], capture_output=True)
        if merged.returncode:
            conflicts.append(path)
        plan.append(("merges", path, merged.stdout))
counts = {}
for kind, path, _ in plan:
    counts[kind] = counts.get(kind, 0) + 1
print(f"{copy.name}: {old[:9]} -> {new[:9]}:", ", ".join(f"{n} {k}" for k, n in counts.items()) or "nothing")
for kind, path, _ in plan:
    if kind == "merges":
        print("  merges", path)
if conflicts:
    sys.exit("conflicts, nothing is changed: " + ", ".join(conflicts))
if do:
    for kind, path, data in plan:
        file = copy / path
        if kind == "goes":
            file.unlink()
        elif kind != "has it":
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(data)
            if git("ls-tree", new, "--", path).stdout.startswith("100755"):
                file.chmod(0o755)
    if not branch:
        git("update-ref", "--no-deref", "HEAD", new)
    git("read-tree", "HEAD")
    subprocess.run(["git", "-C", str(copy), "update-index", "-q", "--refresh"], capture_output=True)
    print("done; changed in the copy now:", len(git("status", "--short").stdout.splitlines()), "paths")
