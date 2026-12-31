# Stage 7, step 1: the write leaves the flow core as a value

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uj/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/flow`.
Your name for messages and labels is `l1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` and `op-26` delete parts of the older data path and its observation in `lib/src/graph/*`, `lib/src/observability/*`, `lib/src/metrics/*`.
- `s6-7` changes the loop of the driver in `lib/src/management/runtime/*`.
- `fq1` repairs the queue of delayed work in `components/state-stores/*` and `shared-tests/`.
- `sd1` repairs the end of the tasks at a shutdown in `graph-runner/src/runner.rs` and `lib/src/graph/engine/controller/data_flow.rs`.
Nobody else writes in `graph-flow/`. You write ONLY there.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A graph is a memory graph or a logged graph, as one choice for the whole graph. In a logged graph every step
goes to the store whole, through one line of writes, in the order in which it happened (rules L1 to L6, A14
to A16, LG1 to LG6; models `lib/spec/lcg.qnt` and `lib/spec/graph_flow_logged.qnt`). The flow core
(`graph-flow/`, this crate) does every action of the two models with a store since stage 3 of the plan, and
its tests replay runs of the models. But it does that with a store that answers at once, inside the action:
`Store::write` and `Store::read` (`stored.rs`) are plain functions, `Logged::logged` (`log.rs`) puts a `Write`
on the line and, at `ahead` zero, gives it to the store inside the action; `Flow::store` gives the next one.

The runner (`graph-runner/`) holds the flow under one lock that is never held across an await
(`Shared`, `shared.rs`). A store on disk cannot write under that lock. So the runner cannot use the logged
flow as it is, and every later step of stage 7 (the store, the stored form, the runner, DrasiLib: 20 steps,
the longest chain is 11) builds on the form of the write. That form is your step.

Read first, completely: `<work>/.overhaul/surveys/stage-7.md`
(a survey of today, read only: sections 1, 2.2, 2.3, 2.4, 2.5, 3.1, 3.3 and the row of step 1 in section 4;
it describes the code of this tree, and where it and the code differ, the code is right and you say so);
the root `AGENTS.md` and `lib/spec/AGENTS.md`; `lib/spec/rules/computation-graph.md` (the rules named above);
the headers and the actions `store`, `crash` and what uses `ahead` in `lib/spec/lcg.qnt` and
`lib/spec/graph_flow_logged.qnt`; `graph-flow/src/{log, stored, flow, graph_flow}.rs`;
`graph-flow/tests/flow/{logged, logged_run, properties}.rs`; `lib/spec/overhaul/choices.md` (search "logged").

## What to build

1. **The write is a value that leaves the flow.** An action that is stored puts its `Write` on the line, as
   today. The caller takes the next write of the line out of the flow (a plain function, no future, no
   store inside), stores it wherever and however long it likes, and then tells the flow ONE of two things
   for that write: "the store has it", or "the store failed". Between the take and the answer the flow is
   usable: actions happen as far as the line allows (`ahead`), and no second write is given out before the
   first is answered, because the line is one line and has an order (L1).
   - "The store has it" is the model's action `store`. It is the only moment at which the flow's picture
     of what the store has moves, exactly as today when `Store::write` returns.
   - "The store failed" is what a failed `Store::write` is today: the flow refuses everything until `crash`.
   - At `ahead` zero the model has ONE action: the graph and the store move together, and the line stays
     empty (`lcg.qnt`, `logged`; the property of L2 is `line.length() <= AHEAD`). In the code that action has
     two halves, the call and the answer "the store has it", and between them the flow refuses EVERY action,
     stored or not, and `accept`; only the answer, "the store failed" and `crash` go on. So no action sees the
     middle. (Corrected by `main` on 2026-12-30 after `l1` read the model: the first form of this point said
     that only stored actions wait, which the model does not allow. Choice 53.)
2. **A part of the write that belongs to the caller.** L1 wants all of a step in one write: the state of the
   component, its index, its notices and, for a source, its position in its own log. The flow knows none of
   them. Give the `Write` a part that the flow carries and never looks into (a type parameter or what fits
   the crate best; no `Box<dyn Any>`), which the caller puts in when it asks for the action and gets back
   with the write, and again at `read` after a crash, with the component and the step it belongs to. A step
   that the flow refuses leaves nothing of that part behind. Say in the documentation that the flow gives no
   meaning to it.
3. **Keep the form of today as a thin layer** for the tests of this crate, if that is the smallest way to
   keep them: a helper of the tests that takes each write and answers it at once from a store in memory.
   Not a second way in the library: one way in `src`, and the helper under `tests/` or `cfg(test)`.
4. **What a crash and a restart are** stays as the models have it (`crash`; LG4, LG5): after "the store
   failed" and after a `crash`, the flow is built again from what the store has (`read`). A write that was
   taken and never answered is not in the store's picture: say what the flow does with it at a crash, and
   test it (the model: what was not stored is gone, L4).

## Tests

- Every test of the crate passes: the replay of the model's runs (`logged_run`), the properties
  (`properties.rs`), the random states. If a test must change because the FORM of the call changed, change
  the call and no assertion; list each such test. No test is deleted.
- New, each named after its rule so that `rule_tests.py` counts it: the two answers of a write; `ahead` zero
  as a wait (`l2_…`: one step happens, the second waits, the answer lets it go on); `ahead` two; the order of
  the line with two components (`l1_…`); a write that was taken and not answered at a crash (`l4_…`); the
  caller's part comes back with its write, and again after a crash, and is gone for a refused step (`l1_…`);
  no second write is given out before the first is answered.
- The properties of the models as checks in Rust (`properties.rs`) run after every step of your new tests
  where the existing harness does that for the other tests.

No change outside `graph-flow/`, except its lines in an `AGENTS.md` if a sentence there becomes untrue (the
root `AGENTS.md` has one paragraph on `graph-flow/`). No change of a model, a property, a rule page or the
register. No clock, task or I/O in this crate: that is its contract.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label l1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/l1/`. While you work use `cargo check --locked -p drasi-graph-flow --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the compiler warns of it in this crate and the clippy run with `-D warnings` refuses it. What only the replaced form called goes with it.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-flow --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-flow --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-flow -- --check`,
  `cargo test --locked --doc -p drasi-graph-flow`, `python3 lib/spec/overhaul/rule_tests.py`, and
  `cargo check --locked -p drasi-graph-runner --all-targets` (the runner uses the memory form only: it must still
  compile, and if a call of it must change, change the call and nothing else there, and name it in the report).
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The functions of the new form, each in one line, as the runner will call them. How `ahead` zero maps to the model, with the lines of the model. The tests whose calls changed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
