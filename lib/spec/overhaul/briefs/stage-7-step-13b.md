# Stage 7, step 13b: the stored Graph Time, and what the begin from the store left open

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vy/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s7-13b`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Engineers of stage 6 work in `lib/` (`s6-6cl` in the controller, `s6-9a` in the management, `s6-12a` in a
  new test file), and `d82` reads faults in a copy that is not merged. Nobody else works in `graph-runner/`
  or `graph-flow/`. You change nothing in `lib/` or `components/`, but one sentence of the text of
  `Data::Erase` where it is defined, and a sentence of an `AGENTS.md` that states the fault.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What this step is
The graph of this brief is `orders -> big-orders -> email`, a logged graph with the store `disk`.
**Today** a runner begins from `disk` (`Runner::logged`, step 13), and the Graph Time that `disk` has is too
early. The clock says 14:00, `orders` pushes, the process ends, and the clock is set back to 13:00. The new
process can then tell a time before 14:00. Also, two cases have no test, and one row of the page of the calls
is wrong.
**The design.** C8: "Graph Time is the current time." In `lcg.qnt` the action `crash` uses `awake`, which
keeps `now` of the graph and not the one of `disk`: "Graph Time is not turned back". LG2: data outlives its
object. LG3: only a removal erases.
**This step** makes `disk` have, with every write, the latest Graph Time that the runner has told, corrects
the page, and writes the missing tests. The next steps (14 to 16) work in `lib/`.

## What is there
*The two times.*
- The flow core has a count, `World::now` (`graph-flow/src/world.rs`). It begins at the time that the runner
  gives. `commanded` adds one when a drain begins, and `stamped` when a component ceases. `Marks::advance`
  (`graph-flow/src/log.rs`) puts it into `Write::graph_time` when the write goes onto the line.
- The runner has the clock: `Clock` (`graph-runner/src/shared.rs`), read by `Shared::now`. This is the time
  that a host and a component are told. Nobody is told the count of the flow.
- `StoredForm::write` (`stored_form.rs`) puts `Write::graph_time` into the row `GraphRow`. `Runner::logged`
  reads it with `StoredGraph::graph_time` and gives it to `Clock::new` as `reached`: the clock begins no
  earlier. The flow and `Observed::Began` get the time of that clock (`World::begins_from`).
- `line` (`line.rs`) takes a write under the lock (`World::next_write`), opens the lock, and makes the rows
  (`store`). The clock can be code of the host, so nobody reads it under the lock
  (`c8_no_look_at_the_clock_of_the_host_is_under_the_lock`, `tests/runner/end.rs`).
*The first read, `graph-runner/src/beginning.rs`.*
- `rows` catches a panic of `GraphLog::scan`. That panic, and an error of `scan`, become
  `RunnerError::LogNotRead`. Nothing is written: the line starts later. No test does this:
  `l4_a_log_that_cannot_be_read_is_refused_and_unchanged` only damages rows. The scripted store has no word
  for a read that panics or fails. `Written` (`tests/runner/logged.rs`) is a log around it.
*The inputs of a reader that has run.*
- `GraphFlow::change_inputs` (`graph-flow/src/graph_flow.rs`) refuses with `GraphError::ReaderKeepsItsData`
  when the reader has no object and the graph has its data. The runner answers `RunnerError::ReaderHasRun`
  (`named` in `world.rs`). So the row "the same in a logged graph, and the reader has run (K2)" is wrong:
  `object_gone` keeps the data, and `connect` and `disconnect` are then refused.
- The way is in the comment of `GraphFlow::add_connection`: report the reader as `NotInGraph` (in the runner:
  `Runner::leaves`), change its connections, report it as in the graph again.
  `lg2_a_reader_that_has_run_keeps_its_inputs_until_it_is_erased` (`graph-flow/tests/flow/logged_changes.rs`)
  shows it on the flow, and no test on the runner.
*An exchange in a logged graph.*
- `prepares` answers `RunnerError::NotInALoggedGraph` (`World::allows`), and
  `uf2_a_logged_graph_exchanges_no_object_with_its_plan` tests it. Only `prepares` makes a `Prepared`, so a
  logged runner never gives one. `built_with` with one of ANOTHER runner is refused earlier, with
  `RunnerError::UnknownComponent`, and gives the object back.

## Tasks
1. **`disk` has the latest time that the runner has told.** The time in `GraphRow` is the later of
   `Write::graph_time` and the clock of the runner. The clock is read after the line has taken the write and
   the lock is open again, so every time that was told before counts. The smallest place is `line.rs`, which
   has `Shared`, and one more argument on the way to `GraphRow`. `Write::graph_time` and the form of the row
   stay as they are. `Runner::logged` then begins no earlier, with no change.
2. **The texts about the time are true**: the last point of "A new process goes on" in `lib.rs`, the comment
   of `StoredGraph::graph_time`, and the comment about the stops in
   `c8_the_graph_time_is_never_before_the_stored_one`. Its assertions should hold as they are: its hour is in
   no write. If one does not, report.
3. **The page of the calls is right for a reader that has run.** The row in `lib.rs` becomes: "| the same in a
   logged graph, and the reader has run (LG2, LG3) | stop it, `dispose` with `Data::Erase`, [`Runner::leaves`], which erases its
   data, `disconnect` or `connect`, build it, [`Runner::built`] with `false` and start it. It begins again,
   and so do its readers |". Correct each text that says that an object that is gone is enough: the refusals
   of `connect` and `disconnect` in the table, the comments of these two and of `sender_is_back` in
   `runner.rs`, and `RunnerError::ReaderHasRun`.
4. **A log that panics or fails in ANY call of the first read is `RunnerError::LogNotRead`**: today a panic
   of `GraphLog::stored_through` there (`read` in `beginning.rs`) goes to the caller of `Runner::logged`.
   Nothing is written, and a second try goes on.
5. **The row about a new port** in the page of the calls (`remove` and `add`, "its readers are disconnected
   first") has the same gap for readers that have run: point it to the row of task 3.
6. **The missing tests** are there. A log that panics is a small `GraphLog` in the tests of the runner.

## Decided for you
- `choices.md`, stage 7: "The store has, with every write, the latest Graph Time that the runner has told, and
  a new process begins no earlier", and "No rule and no model changes: only what the runner writes". It
  replaces "store no time of your own" of step 13.
- `graph-flow/src/` does not change. In the models `now` moves "only when a component ceases processing or a
  drain is asked for" (`mcg.qnt`, C8). With the clock in `World::now` the stamps `since` (S1), `drain_at` (F2)
  and those of the records (A1) would not be those of the recorded runs in `graph-flow/tests/`.
- What else reads the row keeps its meaning: the epochs are a field of their own (C9), a notice is due by the
  clock (C10), and `replays` keeps the count of the flow and takes the beginning from `Observed::Began`.

- `dispose` gets `Data::Erase` in the row of task 3: the data of the reader is erased, though it stays in the
  definition. Where the text of `Data::Erase` says only that the component leaves the graph, add this case
  in one sentence.
- The count of the flow can be ahead of a clock that stands still (several drains). Then the next process
  begins later than the old one told. That stays: later is allowed. Say it in the text of task 2.
- A time that the runner told after its last write is lost with the process. That stays: nothing that is
  stored has it. Say it in the text of task 2.
- A plan of another runner gets no test: no host can make one.

## Not in this step
`lib/`, `components/`, a runner over RocksDB, and any change of a model, a property or a rule.

## Tests
In `graph-runner/tests/runner/`, in `begins_from_store.rs` if no file is named, at `steps_behind` 0, 1 and 3.
- `c8_a_new_process_begins_no_earlier_than_the_time_that_was_told`: a clock of the host goes on by an hour,
  the runner tells it, `orders` pushes, the process ends. The clock is set back, and the new process begins at
  the told time. `replays` takes the run (C8, `awake`).
- `c8_a_clock_that_went_forward_is_followed`: the new process begins at the later clock (C8).
- `c8_the_time_is_not_lost_over_three_processes`: the second has the early clock and makes only its first
  write. The third begins no earlier than the first one told (C8).
- `c8_a_write_has_the_time_at_which_the_line_takes_it`, at 3: one write is held, and one waits behind it. The
  clock goes on and is told, both are stored, the process ends. The next one begins no earlier (C8, L1).
- `c8_the_row_has_the_later_of_the_two_times`, in `src/stored_form/tests/flow_run.rs` (C8).
- `l4_a_log_that_panics_or_fails_in_the_first_read_is_refused_and_unchanged`: `scan` panics or fails at the
  rows of the flow or of a component, and `stored_through` panics: `LogNotRead`, no write, and a second try
  goes on (L4).
- `lg2_lg3_a_reader_that_has_run_is_erased_before_its_inputs_change`, in `logged.rs`: after `object_gone` of
  `big-orders`, `disconnect` and `connect` answer `ReaderHasRun`, with no write. After `leaves` it reads
  `returns` and not `orders`, has nothing of its old data, and `email` restarts (LG2, LG3, B7). `replays`
  takes the run.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-13b-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-13b/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-graph-flow --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -- --check`,
  `cargo test --locked --doc -p drasi-graph-runner -p drasi-graph-flow`, `cargo check --locked -p drasi-lib --tests`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-graph-runner -E 'test(/c8_/) | test(/l4_a_log_that_panics/) | test(/lg2_lg3_/)' --stress-count 20`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. Where the clock is read and what the row gets. Each text that you corrected. Each statement of the brief about the code that was wrong. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
