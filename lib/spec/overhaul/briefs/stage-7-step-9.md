# Stage 7, step 9: the runner works with a log (the one line of writes), and a small repair first

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uw/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `s7-9`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Another engineer changes the registry of component types in `lib/src`, `components/contracts/src`, `components/scripted/`
  and `components/test-graph/`. A second one writes in `components/state-stores/rocksdb/`. A third works on the design models.
You write only in `graph-runner/`. Steps 9 to 13 of this stage are one line of work in this crate, one engineer at a
time, and you are the first. If the flow core (`graph-flow/`) or `lib/` must change, STOP and tell `main` what and why.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A logged graph sends every step of every component to ONE store, whole and in order, and the graph may be at
most `stepsBehind` steps ahead of the store (rules L1 and L2 of `lib/spec/rules/computation-graph.md`; models
`lib/spec/lcg.qnt` and `lib/spec/graph_flow_logged.qnt`). The flow core can do this since steps 1, 3 and 4 of
this stage, the store can since step 2, and the form of the stored rows is there since step 5. The runner
cannot: `World::new` makes a memory flow (`GraphFlow::new`), nothing takes a write off the line, and no call
of the runner can answer "wait for the store". After this step a runner made for a logged graph runs its flow
with a log, one task stores the writes in order, and every call that puts something on the line waits and is
asked again when the line is full. A memory graph works exactly as today.

## Read first

- `<work>/.overhaul/surveys/stage-7.md`: sections 2.2, 2.3, 2.4, 3.1 and 3.3, the rows of steps 9 to 13 in
  section 4 and the notes under the table. You do step 9 only: know what 10 to 13 will add, and build nothing of it.
- The rules L1 to L6, A14 to A16 and LG1 to LG6 on the rules page, and the actions `store`, `storeFails`,
  `crash` and the guard of the full line in `lib/spec/lcg.qnt`. The model is the rule. Read an action before
  you rely on what it allows.
- The flow core, with all its rustdoc: `graph-flow/src/graph_flow.rs` (`GraphFlow::logged`, `next_write`,
  `store`, `store_failed`, `crash`, `behind`, the section "The caller repeats each erase that was open"),
  `flow.rs` (`is_in_an_action`, `Reason::LineIsFull`), `log.rs` (`Logged`, `Logging`, `Write`), `stored.rs`.
- The store: `core-types/src/interface/graph_log.rs` (`GraphLogStore`, `GraphLog`, `GraphWrite`), the store in
  memory `core/src/in_memory_index/in_memory_graph_log.rs`, and the scripted store of the kit
  `components/scripted/src/state_store.rs` (it fails a write, holds a write or the answer "stored", ends the
  process before or after a write, counts the writes; a dev-dependency of this crate already).
- The stored form in this crate: `graph-runner/src/stored_form.rs` and its tests, above all
  `stored_form/tests/flow_run.rs`, which is a small host that does by hand what you now build into the runner.
  Its author left four duties for you. Check each against the code:
  1. give `StoredForm::write` the `Names` of the moment at which the write went on the line, not those of the
     moment at which it is stored (a component can leave in between);
  2. (step 10, not yours) the session and the state changes of a component are appended to the write;
  3. after an error or a failed store, read the store again before the form is used again;
  4. the count of loads is stored no later than the first write of that load (`Epochs::to_store`).
- The runner: `world.rs`, `shared.rs` (one lock around the `World`, never held across an await: keep that),
  `runner.rs`, `error.rs`, `work.rs`, `world/commit.rs`, `observed.rs`, and the tests in `tests/runner/`.
- The watcher, which came into the runner in the step before yours (`src/watch.rs`, `src/world/watched.rs`,
  `tests/runner/watch.rs`): it is told what happens to the data, after the lock is open. Its author asks the
  line of writes to keep four things, and its 25 tests hold you to them: what is told is made before the flow
  takes the records and is told only after the flow did; `finish` returns `false` for a record that was given
  back; `sent` calls `tells_who_lost`; `settle` calls `tells_loads_that_ended`. A call that waits for the
  store and is asked again must tell each moment once, not once for each asking: show it with a test.

## Task A, first and small: a repair, with a failing test first

A component that is removed and added again under the same `ComponentId` gets a new place in the flow, and the
flow counts epochs for each place. So its first new epoch has the number of an epoch that it used before, and
two different records can get one id (rule C9: an id is never used twice; the owner: after a removal "new
epoch and numbers begin again", which means a NEW epoch number). The stored form makes it worse: it deletes
the kept epoch of a component that left when the row of the new one is stored. Write the test that shows two
records with one id (memory graph: remove `orders`, add it again, push), see it fail, then repair it in
`world/epochs.rs` and where the stored form drops the kept epoch, so that the epochs of one `ComponentId`
only go up for as long as the runner (and, in a logged graph, the store) lives. If the smallest repair needs a
change in `graph-flow/`, STOP and tell `main`. Report this task under its own heading.

## Task B: the runner with a log

1. **The choice.** A runner is made for a memory graph, as today, or for a logged graph: with the open log
   (`Arc<dyn GraphLog>`) and `stepsBehind` (`Logging::ahead`). It is one choice for the whole graph (M1), made
   once, at `Runner::new`. Show the call site first in your report and keep it small: a host writes one
   option more, and nothing else of its code changes. One runner type for both graphs; how the `World` holds
   the two flows is your choice (say why), but no code path of a memory graph may get slower or take a lock more.
2. **The line** (`src/line.rs`, new). One task for each logged runner takes the writes of the flow in order
   (`next_write`), makes the rows through the stored form with the names of the moment the write went on the
   line, gives them to the log OUTSIDE the lock, and tells the flow `store(number)` or `store_failed(number)`.
   The answer of the log "stored through n" is what moves the line; follow how `flow_run.rs` uses `write` and
   `stored`, and say in the report what "the store has it" means for a store that answers `stored` later
   than `write` (the scripted store can hold that answer).
3. **Every call can wait.** Each call of the runner that puts something on the line (the push of a source,
   the end of a step, the begin and the end of a load, a report of a state, a command of the switch, a change
   of the size of a buffer, the complete restart, the end of a drain) can meet a full line or the open half of
   an action (`Reason::LineIsFull`, `is_in_an_action`). Then it waits for the line and is asked again, and no
   part of the refused call is left in the state of the runner. At `stepsBehind` zero an action has two
   halves, the call and the answer of the store, and nothing else happens between them (L2). A wait for the
   store is never an error and never a failure of a component, and the runner says that it waits (the
   picture a host reads comes in step 16: keep the fact where that step can read it).
4. **A store that fails.** The flow refuses everything after `store_failed` until `crash`. In this step the
   runner stops its work, keeps the cause and gives it as one error of `error.rs` to every call. Beginning
   again from the store is step 13: build no recovery.
5. **Not in this step.** The state, the indexes and the notices of a component in the same write (step 10):
   the writes of this step carry what the flow gives and `session: None`, and today's order of the index
   commit and the state write stays. The push that waits before it drops an unstored record (step 11). The
   load, the erasure and the restart on the line beyond what the flow already asks (step 12). A runner that
   begins from a store with data (step 13): yours begins with an empty store only.
6. **Tests** in `tests/runner/logged.rs` (new, a module of the test program `runner`), with the scripted
   store, named after the rule where a rule fits (`l1_…`, `l2_…`, `a14_…`):
   one step of `big-orders` is one write, with its number; the steps of two senders reach the store in the
   order in which they happened; with the store held, the graph is never more than `stepsBehind` steps
   ahead, the next call waits and goes on when the store does; at zero no second step happens before the
   first is stored; a command and a change of size go through the line; a call that waited left nothing in
   the state (a snapshot before and after); a failed write ends the work with the one error and no component
   is Failed for it; a memory graph makes no write. Every test of the runner that exists passes unchanged.
   Run the tests of the log 20 times in a row once at the end, because they hold and release a store.

## What not to do

- No new action in the flow core and no change of a model, a rule or a property.
- Nothing in `lib/`: DrasiLib keeps making a memory runner until steps 15 and 16.
- No sleep and no poll in the line or in a test: the store wakes the line, and a test holds and releases.
- No second lock around the store, and no disk work under the lock of the `World`.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-9-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-9/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components -- --check`,
  `cargo check --locked --workspace --all-targets`, and `cargo nextest run --locked -p drasi-lib --test management` (DrasiLib uses the runner: it must pass unchanged).
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

Task A under its own heading: the failing test, the cause, the repair. Then task B: the call site of a logged runner. How the `World` holds the two flows, and what a memory graph pays (nothing: show it). The line: who wakes it, what it holds while it writes, what "stored" means. The calls that can wait, each by name, and how a caller is asked again. A failed store. What steps 10 to 13 must know. Each test by name. What you could not confirm. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
