# Flow core: repairs after the review of the logged graph

YOUR TREE: `<work>/.overhaul/review/flow-logged/drasi-core`
(the reviewer's frozen copy; the reviewer has finished). Work, build and test ONLY there, and only in the crate
`drasi-graph-flow`. Build with
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/flow`.
The copy has no `.git`. Another engineer adds property checks to the same crate in another tree (new files
only); the primary joins the two. So do not rename or move a function, and do not reformat lines you do not
change.

Read first: root `AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); the review
`<work>/.overhaul/reports/review-flow-logged.md` (all of it: it
is your task list, with the smallest case for each finding); the reviewer's scratch tests and runs in your tree
(`graph-flow/tests/scratch_review.rs`, `graph-flow/review-runs/`: they prove the findings; make real tests of
what is worth keeping and remove the rest at the end); `lib/spec/lcg.qnt`, `graph_flow_logged.qnt`, `mcg.qnt`;
the rules C2, A2, A3, G5, L1 to L6, A14 to A16, LG1 to LG6 on `lib/spec/rules/computation-graph.md`.

## What to repair, in this order

Each: first the test that fails (from the reviewer's case), then the code.

1. **Finding 1, which can lose data.** `GraphFlow::crash` works from the last report that the flow has
   FOLLOWED. A removal that was refused because the line is full, or that was not reported yet, is forgotten
   after a crash: the component is not in `behind`, data goes on, and when it is added again it goes on from
   its old position. The model keeps `NotInGraph` across the crash, names the component in `behind`, and begins
   it again with a new epoch (LG1, LG3, LG5). Repair it so that the code equals the model in the reviewer's
   runs of `graph_flow_logged_replace` with the wider bound, and check the same path for every other state
   that the flow had not followed at a crash (not only a removal).
2. **Finding 2, in BOTH graphs, older than the logged graph.** `World::released` takes the position away and
   does not trim the sender's buffers; the model's `settled` calls `tidy` (C2; the property that a buffer with
   no placed reader keeps nothing). The reviewer's trial (`self.trimmed_inputs(graph, c)` at its end) passed
   all runs of the wide graph. `drasi-graph-runner` uses this code: its tests must pass unchanged, and if one
   of them expected the old behaviour, report it and do not change it.
3. **Findings 4, 5 and 6: the tests.** The seven real gaps of the fault table of finding 6 each get a test
   that fails with that fault put in (put it in again, see the test fail, take it out). The recorded runs get
   the situations of the table of finding 5 that have 0: `process` waits for the store (L6), a reduce waits
   (L6), a crash after a Source Time is stored, a crash with late records stored, a crash with a reader in
   error stored, a crash while an erasure is due, and in a joined graph a user's command, `begin` and `tick`.
   The example graphs of the models cannot reach some of these: do NOT edit a file in `lib/spec`. Put the
   wider graphs (the reviewer's `logged_deep` and `graph_flow_logged_wide`, and others you need) in a Quint
   file of the crate's own tests that imports the model unchanged with other constants, and make the runs from
   that with `make_runs.py`. Say in the report which situation is now in which run, with counts.
4. **Finding 7, the cost.** `Marks::advance` walks every record of a changed buffer to find the new ones, so a
   slow reader makes every push slower. Read from the end. Measure one push at 100 components with 0, 1,000
   and 10,000 records waiting, before and after (release build, three runs each).
5. **Findings 9 and 10**: `make_runs.py` ends with an error code and changes no file when the simulator fails
   for one graph; the text of `FlowError::StoreFailed` says what the code does.

NOT yours (they wait for the owner or for a later stage): finding 3 (a process that starts from a store that
has data, and what becomes of `born`, the Graph Time and `accepted`), finding 8 (the engine fills the list of
reactions) and finding 11 (L5).

## Rules

- You change no model, property or rule. The simulator only (`quint run`, fixed seeds); never `check.py` or TLC.
- The memory graph's public API does not change.
- Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
  "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label f35r-<what> -- <command>`. Keep script files in a folder of
  your own name in the scratch folder.
- At the end: `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner --no-fail-fast` (457 pass
  before the review's scratch tests), `cargo clippy --locked -p drasi-graph-flow -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-flow -- --check`, `python3 lib/spec/overhaul/rule_tests.py`,
  `cargo tree -p drasi-graph-flow -e normal` (no dependency). The crate's default test run stays under 10 s.

## Report (final message, at most 25 lines)

For findings 1 and 2: the test that failed first and the repair in one line each. For 3: the seven faults and
the test that now catches each; the table of situations with the run and the count. For 4: the numbers. Every
file you changed. Anything in the review that you found to be wrong. The summary line of each run. Say plainly
what you could not confirm.

Budget: 180 minutes. After 90 minutes send `main` one line: what is done.
