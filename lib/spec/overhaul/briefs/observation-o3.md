# What an operator sees, step O3: the runner tells what happens to the data

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ut/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `o3`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-5` writes `graph-runner/src/stored_form.rs` (new), `graph-runner/src/world/epochs.rs`, one line in `graph-runner/src/lib.rs`
  and one test in `graph-runner/tests/runner/process.rs`. Do not edit `epochs.rs` or `process.rs`.
- `s7-4` writes in `graph-flow/`; `s7-17` in `components/scripted/`; `op-27` deletes the pipes of the older data path in `lib/src`.
After you, the next engineer in `graph-runner/src/world.rs` puts the line of writes of a logged graph into it. So keep
your lines in `world.rs` few: one short call at each moment, and every type and all logic in your new file.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

When the data path moved to the runner, everything that told an operator about the data went: no count of
records, no time of a step, no count of refused pushes, late records, slow readers or lost places as a
series, and no span of a step (`lib/AGENTS.md` says so: `observability` records "nothing about the data
between components"). A survey lists what comes back and how:
`<work>/.overhaul/surveys/observation.md`. Read all of it first; sections 1, 2 and 3.1 are your
step, and section 5 calls it O3.

Its result, which `main` accepted: the series are NOT fed from `Observed` (`graph-runner/src/observed.rs`: the
record that tests replay on the model; an unbounded queue, sent under the lock, with no failure, refusal,
late mark, lost place or time). The runner gets ONE watcher in its `Options`. The runner calls it on the
task that did the work, AFTER the lock of the graph is open, in the way `thrown_away` leaves the lock in
`shared.rs`. Without a watcher the cost at each moment is one test of an `Option`: nothing is collected and
nothing is allocated. Later steps, not yours: the subscriber in `drasi-lib` that turns the moments into
series and spans; the names of the series; the trace context and the time of the push beside a record.

Read also: the root `AGENTS.md`; `graph-runner/src/{shared, world, side, work, session, runner, event,
observed}.rs`, `work/load.rs`, `world/{notices, load, commit}.rs`; the tests `graph-runner/tests/runner/observed.rs`.

## What to build

1. **`graph-runner/src/watch.rs` (new): the watcher and what it is told.** A public trait (or one function
   type) and one public value for each moment, re-exported from `lib.rs`, with `Options::watcher`. A moment
   names its component by the lasting `ComponentId` and a port by its NAME (never a place of the flow: a
   subscriber cannot read those), and carries plain numbers: no `Record`, no `Change`, no clone of data.
   Write the documentation of each moment so that the engineer of the subscriber needs nothing else.
2. **Every boundary of section 2 of the survey, each told by its ONE owner there**, with what its column
   "What is missing" lists:
   - a push of a source that is accepted (the count of records and of changes, by insert, update and
     delete; the port); a push that is refused, with a reason that has a fixed, small set of values (a
     transform, the schema, the switch, the state, the port, the position, a second push, the store): from
     `Side::push` and `World::push`, and a refused push of a step from `Side::check`;
   - a record sent on an OUT port, wherever `World::outputs` is called (a push, the end of a step, a notice);
   - the join takes a record, with the late mark (C5), told once for a record;
   - a step begins and ends: the record, how long the step took, and how long its store took to commit
     (`Session::commit`). The task of the component reads the clock (`Instant`), outside the lock, and only
     when there is a watcher: two reads for a step, as section 3.1 says. A step that fails, with the same
     times; a record that passes without a step (B4), marked so;
   - a notice that is due (C10), under a name of its own and not as a push of a hidden sender;
   - a reader that is slow (S4), once until it has caught up; a place that is lost (S3), ONCE for one loss:
     the first trap of section 2 (a loss is told at the loss, and again when the start fails, G9): the
     watcher is told in `sent` and in `data_stands_at` only;
   - a buffer that is resized (S8), with its new size;
   - a load begins, goes on (the count of changes of each part), ends, is given up, fails;
   - a component begins again (B6, B7).
   The second trap: `sent` and a position begin at 0 again with a new epoch. A counter of a scrape must only
   go up. So a moment carries the INCREASE (records, changes), told by the same line of code that moves the
   number, never the number itself.
3. **The order and the lock.** Moments of one call leave the lock together and reach the watcher in the
   order in which they happened. The watcher is never called while the lock of the graph is held, and a
   watcher that asks the runner something (`component_metrics`, the reads that `drasi-lib` uses) must not
   hang. A watcher that panics must not poison the graph: decide what happens (the simplest: the moment is
   lost and the runner goes on) and test it.
4. **`Observed` stays as it is**: it is the replay record of the tests. Do not feed it from the watcher or
   the watcher from it, and change none of its tests.

Not yours: a metric or a span (no `opentelemetry`, no `metrics` crate in the runner); anything in `lib/` or
in `components/contracts/`; the `Record` of the contract and `Stored` in `world.rs` (no new field).

## Tests (`graph-runner/tests/runner/watch.rs`, new, with a watcher that records)

- One test for each kind of moment, named after its rule where it has one (`s3_a_lost_place_is_told_once`,
  `g9_a_place_lost_while_stopped_is_told_once`, `s4_a_slow_reader_is_told_once_until_it_catches_up`,
  `c5_a_late_record_is_told_once`, `c10_a_notice_is_told_under_its_own_name`, `b7_the_increase_goes_on_when_the_numbers_begin_again`,
  `f3_a_refused_push_is_told_with_its_reason` (one case for each reason that a test can reach),
  `c3_a_record_that_does_not_fit_the_schema_is_told_at_its_port`, `c6_a_step_tells_its_record_its_changes_and_its_times`,
  `c6_a_failed_step_and_its_retry_are_two_steps_and_one_record`, `b2_a_load_tells_its_changes`,
  `b4_a_record_that_passes_without_a_step_is_marked`, `s8_a_resize_is_told_with_its_size`).
- `the_increases_add_up_to_the_numbers_of_the_runner`: after 100 orders through three components, the sums
  of what the watcher was told are the numbers that the runner's own reads give.
- `a_watcher_that_asks_the_runner_does_not_hang`; `a_watcher_that_panics_does_not_stop_the_graph`;
  `the_moments_of_one_component_come_in_their_order`.
- Speed: `graph-runner/benches/speed` (read how it is run in `<work>/.overhaul/reports/runner-speed.md`),
  in release, before your first change and after your last, with NO watcher, three runs each: the survey
  says that a loss of more than 2 % is a fault. Then once with a watcher that only counts. Give all numbers.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label o3-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/o3/`. While you work use `cargo check --locked -p drasi-graph-runner --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -- --check`,
  `cargo check --locked -p drasi-lib --tests` (drasi-lib builds the `Options`), `cargo doc --locked -p drasi-graph-runner --no-deps`,
  `python3 lib/spec/overhaul/rule_tests.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The trait and the list of moments, one line each with its owner in the code. What happens when a watcher panics. Each boundary of section 2 that you could not tell as the survey says, and why. The numbers of the speed runs. How many lines of `world.rs` you changed. What the engineer of the logged line must keep when that file changes. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 210 minutes.
