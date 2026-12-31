# The runner's speed, second step: one suspect, two fixes out, true numbers

YOUR TREE IS A COPY: `<work>/.overhaul/trees/p2/drasi-core`
(no `.git` in it). Work, build and test ONLY there. Your files: `graph-runner/src` and `graph-runner/benches`,
and new tests under `graph-runner/tests`. Nothing else: not `graph-flow`, not the contract, not `lib/`. No public
item of the runner changes (another engineer is wiring the library to it in another tree, and the primary copies
your `graph-runner/` back there when you are done). Do not reformat code you do not change.

Read first, in your tree: `AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules), the top of `graph-runner/src/lib.rs`.
Then the report of the work before you, ALL of it:
`<work>/.overhaul/reports/runner-speed.md` (the cases, the
seven fixes with "what the reviewer must know", and the last section "Final numbers (after the scanner fix)").
`S=<work>/.overhaul/scratch/runner-5.3p` has the sources after
each fix (`graph-runner.v0` to `.v7`; your tree's `graph-runner/src` is `.v7` plus small renames of a later step:
`join_window` is now `reorder_window`, and the reading calls of the port types are traits of
`contract::graph_side`), the prebuilt programs and `ab.sh`.

## What is known

- Seven fixes are in the runner. The measurer's verdicts: 2 (fewer takes of the lock) and 7 (the clock read once
  a millisecond) are clear gains; 1 (a thread tries the lock before it sleeps) is mixed on 4 threads; 3 (a commit
  wakes only the components it concerns) is a large gain beside 1,000 components at rest, and its loss in a small
  graph is unknown; 4 (the lock opens during a long load) shows no gain; 5 (wakes after the lock is open) is a
  LOSS; 6 (no watcher for a step that never waits) only equals the state before 5.
- **A build mistake:** `speed.v0`, `.v1`, `.v2` and `.v3` are one file, byte for byte (all contain fixes 1 to 3).
  So every earlier comparison among them compared a program with itself. `speed.base` is the true "before" for
  most cases; for two real queries there is no valid "before".
- **A suspect:** the join of two senders with a window of 10 ms, on 1 thread, did 983 records a second in all
  five runs of `speed.v0` (which has fixes 1 to 3). The first table of the report has 805,000 for that case. That
  is about one record for each millisecond: it looks like a record that waits for a timer where a wake was due.

## What to do, in this order

1. **The suspect, first.** Reproduce it with the code of your tree. Find which fix causes it (build each version
   from `$S/graph-runner.vN` in its OWN target folder and check with `md5` that the programs differ before you
   compare anything). Then say what happens in the code: which wake is missing, or why the wait is right (rule C5:
   a join waits for a sender that lags, up to the window). If a wake is missing, it is a fault and not only a
   cost: FIRST a test in `graph-runner/tests` that fails (with the test clock set by hand: the join takes its
   step when the other sender has pushed, with no advance of the clock; or a bound that cannot pass by luck), THEN
   the repair. Ask also: can the same missing wake leave a component waiting for ever when no timer runs (a
   window of 0, a notice, a drain, a load)? Look for it and test it. If the cause is fix 3 and the repair is not
   small and sure, take fix 3 out and say so.
2. **Fix 5 goes out** (it is a loss). Then measure "all but 5" against all seven and against "before": fixes 6 and
   7 were only measured on top of 5.
3. **Fix 4 goes out** unless you can show what it gives with a direct number (the longest time another source
   waits for the lock while a load of 50,000 covered records runs, with and without it, several runs each). A fix
   with no gain that can be shown does not stay.
4. **Fix 1**: decide from numbers on 1 and 4 threads over hop, chain, 100 readers, the join and two real queries.
   If it loses in a common case (one hop) and wins in another, find the setting that does not lose (fewer tries,
   or tries only when the holder runs), or take it out.
5. **True numbers.** One table: every case of the report, before (a program built from the sources before any
   fix, with the later renames applied so that it compiles against today's contract: say how you built it) and
   after (your final tree), 1 thread and 4 threads, at least 3 takes of 3 runs in turn, the floor beside each,
   the load beside each. Include two real queries, the small-graph cost of fix 3, 10,000 components at rest, and
   `add` and `connect` for 1,000 and 10,000 components (measure only; that slowness is in the flow core and is
   not yours to fix).
6. Say in two lines whether more threads help any case after your final tree, and how much of the time of 4
   threads is waiting for the graph's lock, how much is waking threads, and how much is work (sample it; the
   report shows how the first engineer did). Do NOT split the lock or design that: the primary has decided to
   keep one lock for the graph for now.

## Rules of the work

- Other engineers are building on this machine, so a measurement is NOISY when the floor (the plain channel)
  differs by more than about 10 % between the versions of one set, or the load is above about 6: say so, take it
  again, never pick the better run. Run one measurement at a time.
- After every change: `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow` (392 pass today) and
  `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow --all-targets -- -D warnings`; at the end also
  `cargo fmt -p drasi-graph-runner -- --check` and `cargo bench -p drasi-graph-runner --no-run`.
- Time every build and test run: `. "$HOME/.cargo/env"`,
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`,
  `python3 lib/spec/overhaul/timed.py --label p2-<what> -- <command>`. zsh does not split unquoted variables.
  The first build in your tree builds everything once. Use a release target folder of your own inside your tree
  for the benchmark programs.
- You change no model, property or rule, no test's expectation to make it pass, and no file outside your files.
  Code files must not contain the words the name gate refuses ("native", "legacy", "ordinary", "sink",
  "consumer", "computation", "bootstrapper" in identifiers; the primary runs the gate after the copy back).
- Write into `<work>/.overhaul/reports/runner-speed.md` under a
  new heading "Second step": the cause of the suspect, what went out and why, the true table, the answer to 6.
  Keep what is there, and mark at the top which earlier rows compared one program with itself.

## Report (final message, at most 25 lines)

The suspect: cause, whether it was a fault, the test, the repair. Which fixes are in your final tree and which
went out, each with its numbers. The true table for the four main cases (hop, chain of three, 100 readers, two
real queries; 1 and 4 threads; before → after; floor). The answer to 6. The summary line of the final test and
clippy runs. What stayed noisy and what you could not confirm.

Budget: 150 minutes. After 75 minutes send `main` one line: where you are.
