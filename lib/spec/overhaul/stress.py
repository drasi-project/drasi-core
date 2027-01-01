"""Run one random-run seed many times from the built test program, several at once.

usage: stress.py <out-dir> <runs> <at-once> <seed> <test> [lines] [scripts]
Keeps the output of each failure, and counts the failures by the rule that they name.
"""
import collections, concurrent.futures, os, pathlib, re, subprocess, sys, time

os.nice(10)  # a long loop gives way to the builds and tests that somebody waits for

out, runs, at_once, seed, test = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4], sys.argv[5]
lines = sys.argv[6] if len(sys.argv) > 6 else "60"
scripts = sys.argv[7] if len(sys.argv) > 7 else "1"
out = pathlib.Path(out); out.mkdir(parents=True, exist_ok=True)
deps = pathlib.Path(os.environ["CARGO_TARGET_DIR"]) / "debug" / "deps"
programs = [p for p in deps.glob("random_runs-*") if p.suffix == "" and os.access(p, os.X_OK) and p.is_file()]
program = max(programs, key=lambda p: p.stat().st_mtime)
env = dict(os.environ, DRASI_RANDOM_SEED=seed, DRASI_RANDOM_SCRIPTS=scripts, DRASI_RANDOM_LINES=lines)
cwd = pathlib.Path("components/test-graph").resolve()

def one(n):
    began = time.time()
    done = subprocess.run([str(program), test, "--exact", "--include-ignored", "--nocapture"], cwd=cwd, env=env,
                          capture_output=True, text=True, timeout=600)
    text = done.stdout + done.stderr
    if "running 1 test" not in text:
        return n, "THE TEST DID NOT RUN", time.time() - began, text
    if done.returncode == 0:
        return n, None, time.time() - began, ""
    found = re.search(r"seed (\d+), \d+ threads: (.+?) does not hold: (.+)", text)
    return n, (f"seed {found[1]}: {found[2]}: {found[3]}" if found else "failed with no finding"), time.time() - began, text

kinds, times = collections.Counter(), []
with concurrent.futures.ThreadPoolExecutor(at_once) as pool:
    for n, failure, took, text in pool.map(one, range(1, runs + 1)):
        times.append(took)
        if failure:
            kinds[re.sub(r"\[.*", "[..]", failure)[:230]] += 1
            (out / f"fail-{seed}-{n}.txt").write_text(text)
print(f"{sum(kinds.values())} of {runs} runs failed; seed {seed}, {test}, {at_once} at once; median {sorted(times)[len(times)//2]:.1f} s, longest {max(times):.1f} s")
for kind, times_ in kinds.most_common():
    print(f"  {times_:>4}  {kind}")
