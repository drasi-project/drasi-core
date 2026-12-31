# Stage 7, step 3: a logged graph that changes

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ul/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/flow`.
Your name for messages and labels is `s7-3`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` deletes parts of the older data path in `lib/src/graph/*`.
- `sd1` and `ep1` write in `graph-runner/src/*` and `lib/src/graph/engine/controller/data_flow.rs`.
- `s7-2` writes the interface of the store of a logged graph in `core/` or `core-types/` and `shared-tests/`.
- `fq2` writes in `components/state-stores/*`, `shared-tests/` and `core/src/index_cache`.
Nobody else writes in `graph-flow/`. You write ONLY there.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A graph is a memory graph or a logged graph, as one choice for the whole graph. In a logged graph every step
goes to the store whole, through one line of writes (rules L1 to L6, A14 to A16, LG1 to LG6; models
`lib/spec/lcg.qnt` and `lib/spec/graph_flow_logged.qnt`). The flow core (`graph-flow/`, this crate) does every
action of the two models. Step 1 of this stage (in your tree) made the write a value that leaves the flow:
`next_write`, `store`, `store_failed`, `with_part`, `crash(&stored)`; at `ahead` zero an action that is stored
has two halves, and the flow refuses every action between them (choice 53 in `lib/spec/overhaul/choices.md`).

What is missing: a logged graph cannot change. `GraphFlow::add_component`, `remove_component`,
`add_connection` and `remove_connection` (`graph_flow.rs`) are in the memory form only (`impl<P> GraphFlow<P>`).
The logged form has every state change of a component that is in the graph from the beginning (the follow,
`changed`; LG1, LG2, LG3, LG6), and a crash. DrasiLib changes its graph while it runs, so the runner cannot
use the logged flow until the four changes exist there. That is your step.

Read first, completely: `<work>/.overhaul/surveys/stage-7.md`
(read only: sections 1, 2.5, 2.6, 2.7, the row of step 3 in section 4, and 5.9 and 5.10; where it and the code
differ, the code is right and you say so); the report of step 1:
`<work>/.overhaul/briefs/stage-7-step-1.md` and the new
tests `graph-flow/tests/flow/{writes, store}.rs`; the root `AGENTS.md` and `lib/spec/AGENTS.md`;
`lib/spec/rules/computation-graph.md` (LG1 to LG6, L4, A14, A16, C9, G5, G6, P9, P10);
`lib/spec/graph_flow_logged.qnt`: its header and the actions `follow` (with `released`, `begunAgain`, `keeps`,
`born`), `crash`, `request`; `lib/spec/lcg.qnt` where those call it (`givenBack`, `restarted`, `logged`);
`graph-flow/src/{graph_flow, world, graph, stored, log, flow}.rs`; `graph-flow/tests/flow/{logged_states,
logged, logged_run, properties}.rs`.

**Before you write a line, read the model's actions named above.** A brief of this stage was wrong once about
what the model allows, and the engineer who read the model first caught it. If a sentence below is not what
the model does, STOP and tell `main` with the lines of the model. You add no action that the models do not
have, and you change no model, property or rule.

## What the model says (check it)

- The model has a fixed set of places for components and fixed connections; a place is "in the graph" or
  not. A component that leaves is erased through the line (`follow` with the object event "erased":
  `released`, logged). A component that is added again begins again with a new epoch (LG3; `born`). A new
  object of a component that stayed goes on (LG2). The definition is not on the line: which components are
  in the graph outlives a crash by the configuration store (LG5).
- So in the code the four changes are of two kinds. (1) What the definition is: the graph of the flow
  (`Flow::move_to`), the joints, `born`. It is not on the line and not in the store, and after a crash the
  caller gives it again (`crash(in_graph, stored)` has this for the components today). (2) What the flow
  KEEPS for a place: positions, buffers, numbers, epochs, the error. That changes only through the line.

## What to build

1. **The four changes in the logged form**, with the same conditions as the memory form has today (a
   component without inputs is added; a removed one has no object and no reader; a connection is added or
   taken from a reader that has no object, or whose object has never run), and with what the line needs:
   - A removal of a component: what the flow keeps for it must be released through the line BEFORE the
     place is forgotten, and the place can be used again only after that write is on the line. Say exactly
     which call does the release today (the follow with the report that the model calls "erased"), and make
     `remove_component` refuse while the flow still keeps something for the place that is not released
     (a new `GraphError`, with a text that says what the caller must do first).
   - **"Added again too early" is refused.** The plan says that the core flow does not refuse this mistake
     today: a caller reports a component as added again before the flow has taken its removal, and then the
     new one would go on with the data of the old (LG3 broken). Find the place, prove it with a test that
     fails first, and refuse it.
   - A connection that is taken away: the position of the reader at that input leaves the store through the
     line. Look at `Stored::apply` and `Write::readings`: today a write can only put a reading. If the
     release of a removed component already takes its readings out of the store, use the same form; if
     nothing can take one reading out, the `Write` gets that form. After a crash the store must hold no
     reading of a connection that the graph does not have (test it).
   - A connection that is added: the reader has no object or has never run, so it holds nothing; its
     position begins when the model says a position begins. Nothing of it may be in the store before.
   - A component that is added: nothing of it is in the store before its first stored action.
2. **The epochs of removed places are stored.** `World::moved` remembers the epoch of a removed place so that
   no id of a record comes twice (C9) when the place is used again. It is in memory only, so a crash or a
   new process forgets it. Put it in the write that releases the place and in `Stored`, read it at `crash`,
   and test: remove, crash, add again at the same place, and the new records have a higher epoch than any
   record of the old one.
3. **A crash at any point of a change.** After a crash the caller gives the graph of the definition again
   (LG5). Decide from the model, and say in the documentation of `crash`, what the caller gives: today
   `crash(in_graph, stored)` takes the set of components; with connections that change it needs the graph
   too, or the caller makes the four changes again before it reports. Choose the smaller form for the
   caller (the runner), and write its call in the report. What the store has and the graph lacks (a
   removal that the definition has and the line had not taken) is released by the follow after the crash
   (the test `lg3_lg5_a_crash_does_not_forget_a_removal…` shows it for one component): make that true for a
   connection too.
4. **`ahead` zero.** Each of your writes obeys choice 53: while one write is out, nothing else happens.
   A change of kind (1) that writes nothing is not held back by a write that is out, if the model lets the
   definition change at any time (`request`); check it and say which you built.

What the models do NOT decide, and you do not decide either (leave the code as the memory form has it, and
list each case you met in the report): a connection that is added to or taken from a reader that HAS run
(today refused: `ReaderHasAnObject`; DrasiLib gives such a reader a new object that begins again); a place
that is used again by a component of another kind; a rename.

## Tests

- Every test of the crate passes: the replays of the model's runs, the properties, the random states. No
  test is deleted; a test whose call changes form keeps its assertions (list each).
- New, in `graph-flow/tests/flow/logged_states.rs` or a new file beside it, each named after its rule so that
  `rule_tests.py` counts it (`lg3_…`, `lg5_…`, `c9_…`, `l4_…`): the four changes, each at `ahead` 0 and 2;
  a removal that is refused while data is kept; added again too early; remove, crash, add again; a crash
  between each change and its write, and between the write and its answer; a connection removed and a
  crash; a graph of five components in which two leave and one comes back while the others take records.
- The properties of the models as checks in Rust (`properties.rs`) run after every step of your new tests
  where the harness does that for the other tests. The random scripts (`random_scripts.rs`,
  `random_states.rs`) get the four changes as steps if they have them for the memory form.

No change outside `graph-flow/`, except its lines in an `AGENTS.md` if a sentence there becomes untrue. No
clock, task or I/O in this crate: that is its contract.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-3-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-3/`. While you work use `cargo check --locked -p drasi-graph-flow --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-flow --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-flow --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-flow -- --check`,
  `cargo check --locked -p drasi-graph-runner --tests` (the runner must still compile; it uses the memory form),
  `cargo doc --locked -p drasi-graph-flow --no-deps`, `python3 lib/spec/overhaul/rule_tests.py`. Use `--jobs 6` for your builds.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The four calls of the logged form and the call after a crash, each in one line, as the runner will use them. For each sentence of "What the model says": true or not, with the lines of the model. The cases that the models do not decide and that you met. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
