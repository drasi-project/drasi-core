# Plan 8.2, repairs, part 1: the data-flow runner and the kit of the random runs

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vg/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 5 processors, also for
repeated runs: never run more than 5 test programs at once.
Your name for messages and labels is `f4`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/graph/engine/` (the graph's half of an all-or-nothing change). You change
  nothing under `lib/src/`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"The page" is `.overhaul/reports/d82-causes.md`, and "the patches" are in `.overhaul/scratch/d82/patches/`, both
under `<work>`.
"The kit" is `components/test-graph/tests/random_runs/`. P, G, A, B are rules of
`lib/spec/rules/computation-graph.md`.
## What this step is
Example: `orders` -> `big-orders` -> `email`.
The random runs of plan 8.2 found 20 faults. Each has a small test in the kit, in `findings.rs`, with
`#[ignore]`, and the function `Run::without_the_findings` keeps the random runs away from each case. An
engineer then found the causes. Read the page first: its result, faults 13 and 16, the three sightings and
question 1. Read the patches E and O: they are trial repairs on an older tree. Do not apply them blindly;
judge them, and write the repair in the form that fits the code of today.
**You repair what is in `graph-runner/` and in the kit.** Another engineer repairs later what is in
`lib/src/graph/engine/` (faults 1 to 5, 7, 9 to 12, 14 to 18, and patch F of fault 16). You change nothing
under `lib/src/`.
## Tasks
1. **Fault 13 (G9, P5): a reader that lost its place can start after its sender came back.** `big-orders`
   is stopped and lost its place at `orders`. Then `orders` leaves and comes back. `World::moves_the_input`
   (`graph-runner/src/world/sender_back.rs`) gives the reader the connection to the new sender and leaves the
   old one in `lost_at_the_load`. So each start asks for a component that is gone. The rule: the error stays
   until a start request (G9), and it is for the same input, whoever sends on it now. Trial repair: patch E.
   A test of the runner (`graph-runner/tests/runner/sender_back.rs`) fails without the repair.
2. **Then the test of finding 13 loses its `ignore`**
   (`g9_a_stopped_reader_can_start_after_its_senders_came_back`), and its line in `Run::is_left_out` goes
   ("two senders of a reader that is Stopped"). If the test still fails for a cause under `lib/src/`, leave
   both as they are, and say in the report what the cause is.
3. **Sighting 1: "no work" is told while a step of a load still goes on.** A reader gives up a load (A8)
   while a call of its step for that load still goes on. `World::has_work` (`graph-runner/src/world/idle.rs`)
   then counts no work, so `DrasiLib::idle` answers, and the call ends after the rest. The promise of `idle`
   is that no component has work; a call that goes on is work. Trial repair: patch O (a mark on the node while
   its task is inside a load). Use a simpler fact if the code has one, and say which. A test of the runner
   (`graph-runner/tests/runner/idle.rs`) holds the step with a gate, gives the load up, and shows that the
   answer "no work" comes only after the call has returned. It fails without the repair.
4. **Sighting 2: the kit blames the wrong call.** `Run::fail` (`run.rs` of the kit) counts the calls of a hook
   and then arms the failure in the script. A call that comes between the two takes the failure, and the
   check blames another call. Make it exact: the script says which call it armed, under its own lock
   (`Script::fail_next` and `Script::panic_next` are in `components/scripted/src/script.rs`; give them an
   answer, or add a method beside them). No other user of the script changes its behaviour.
5. **Finding 19 is no fault of DrasiLib.** Decided by `main`: the graph is Changing "while the graph has a
   step of its own to take" (P12). A `run` that goes on is no step of the graph, and it can fail at any time.
   So `settled` is right to answer before the graph has seen the end of a `run`. What changes:
   - `Run::the_runs_have_ended` stays. Its text says the rule and names no finding: the kit armed the end of
     a `run`, so the kit waits until the graph has seen it.
   - The test `p12_a_graph_whose_run_has_ended_is_not_settled` waits until the graph tells that `orders` is
     Failed, by the kit's own wait with its limit. Then it calls `settled` and asserts the state and that the
     list of what needs fixing names `orders`. It has no `ignore`, a name that says what it shows, and one
     line of text that says what P12 does not promise.
   - The header of `findings.rs` and each text that counts the findings say the number that is left.
6. **The random runs with these cases back in.** Run the test program of the kit as it is run today
   (`cargo nextest run --locked -p drasi-test-graph --test random_runs --no-fail-fast`), and one longer
   campaign of 300 scripts for each graph by hand (the header of `main.rs` of the kit says how). A new
   failure that a seed shows is a finding: make its smallest test in `findings.rs` with `ignore`, leave its
   case out in `Run::without_the_findings`, and name it in the report. Do not repair it under `lib/src/`.
## Decided for you
- A test of a finding is right when a rule or a model says what it asserts. The page names the rule of each.
- Fault 16 stays as it is: its cause is in `lib/src/graph/engine/controller/data_flow.rs`.
- `components/scripted/src/script.rs` is used by the tests of `drasi-lib` too. Add to it; change no call that
  is there.
## Not in this step
Everything under `lib/src/`. The models. The other 17 findings. A change of what `settled` or `idle` promise.
## Tests
The two new tests of the runner (tasks 1 and 3). The two tests of the findings that lose their `ignore`
(tasks 2 and 5). All four pass 20 times in a row.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label f4-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/f4/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-test-graph -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-test-graph -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-scripted-components -p drasi-test-graph -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The four tests 20 times in a row, with a filter that names them: `cargo nextest run --locked -p drasi-graph-runner
  -p drasi-test-graph -E '<your filter>' --stress-count 20`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each, and for tasks 1 and 3 whether you kept the form of the trial repair. Each new finding of task 6, with its seed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 90 minutes.
