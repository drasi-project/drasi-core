"""Run one test many times from its built program, several at once.

usage: repeat.py <build folder> <program> <test> <runs> <at once> [folder of the crate]
LIMIT=<seconds> ends a run that hangs and counts it (default 120). KEEP=<path> keeps the output of the
first three failures of each kind, in files whose names begin with that path.
"""
import collections, concurrent.futures, os, pathlib, re, subprocess, sys, time

os.nice(10)  # a long loop gives way to the builds and tests that somebody waits for

deps = pathlib.Path(sys.argv[1]).resolve() / "debug" / "deps"
name, test, runs, at_once = sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
cwd = pathlib.Path(sys.argv[6] if len(sys.argv) > 6 else "lib").resolve()
limit, keep = float(os.environ.get("LIMIT", "120")), os.environ.get("KEEP")
programs = [p for p in deps.glob(name + "-*") if p.suffix == "" and os.access(p, os.X_OK) and p.is_file()]
program = max(programs, key=lambda p: p.stat().st_mtime)

def words(part):
    return part.decode(errors="replace") if isinstance(part, bytes) else part or ""

def one(_):
    try:
        done = subprocess.run([str(program), test, "--exact", "--include-ignored", "--nocapture"], cwd=cwd,
                              capture_output=True, text=True, timeout=limit)
    except subprocess.TimeoutExpired as hung:
        return "THE RUN HUNG", words(hung.stdout) + words(hung.stderr)
    text = done.stdout + done.stderr
    if "running 1 test" not in text:
        return "THE TEST DID NOT RUN", text
    return (None, "") if done.returncode == 0 else ("failed", text)

kinds, began = collections.Counter(), time.time()
with concurrent.futures.ThreadPoolExecutor(at_once) as pool:
    for failure, text in pool.map(one, range(runs)):
        if not failure:
            continue
        text = re.sub(r"\x1b\[[0-9;]*m", "", text)
        said = re.search(r"panicked at ([^\n]+)\n((?:.*\n){1,3})|^Error: (.*)$", text, re.M)
        kind = (said[0] if said and failure == "failed" else failure)[:300]
        kinds[kind] += 1
        if keep and kinds[kind] <= 3:
            pathlib.Path(f"{keep}-{list(kinds).index(kind)}-{kinds[kind]}.txt").write_text(text)
print(f"{sum(kinds.values())} of {runs} failed, {at_once} at once, {time.time() - began:.0f} s: {program.name} {test}")
for kind, count in kinds.most_common(4):
    print(f"  {count:>4}  {kind!r}")
