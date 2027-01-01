#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Commits files with a separate index, so that neither the working tree nor a step that runs is touched.

commit_step.py <message file> <source folder> <path>...
The content of each path comes from the source folder (the checkout itself, or a snapshot of an accepted
state). Afterwards the real index is brought to the new HEAD; no file of the checkout changes.
"""
import os, subprocess, sys, tempfile
repo = subprocess.run(["git", "rev-parse", "--show-toplevel"], check=True, text=True, capture_output=True).stdout.strip()
message, source, paths = sys.argv[1], sys.argv[2], sys.argv[3:]
def git(*args, env=None, **kw):
    return subprocess.run(["git", "-C", repo, *args], check=True, text=True, capture_output=True, env=env, **kw).stdout.strip()
assert git("branch", "--show-current") == "main-cg"
assert git("diff", "--cached", "--name-only") == "", "something is staged"
with tempfile.TemporaryDirectory() as folder:
    env = dict(os.environ, GIT_INDEX_FILE=os.path.join(folder, "index"))
    git("read-tree", "HEAD", env=env)
    for path in paths:
        file = os.path.join(source, path)
        if not os.path.exists(file):
            git("update-index", "--force-remove", "--", path, env=env)
            continue
        known = git("ls-tree", "HEAD", "--", path).split()
        mode = known[0] if known else ("100755" if os.access(file, os.X_OK) else "100644")
        blob = git("hash-object", "-w", "--path", path, "--", file)
        git("update-index", "--add", "--cacheinfo", f"{mode},{blob},{path}", env=env)
    changed = git("diff", "--cached", "--name-only", "--no-renames", "HEAD", env=env).split("\n")
    assert sorted(changed) == sorted(paths), set(changed) ^ set(paths)
    git("commit", "-q", "-s", "-F", message, env=env)
git("read-tree", "HEAD")
subprocess.run(["git", "-C", repo, "update-index", "-q", "--refresh"])
print(git("log", "-1", "--stat", "--format=%h %s"))
