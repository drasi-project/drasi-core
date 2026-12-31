# Stage 7, step 4: the flow of a logged graph begins from a store that has data

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ur/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/flow`.
Your name for messages and labels is `s7-4`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-5` writes the stored form of the flow in `graph-runner/src/stored_form.rs` (new) and `graph-runner/src/world/epochs.rs`.
  It turns a `Write` of this crate into bytes with LASTING ids, and reads the bytes back as a `Stored` for you.
- `o3` writes in `graph-runner/src/{watch.rs (new), world.rs, side.rs, work.rs, shared.rs, runner.rs}`.
- `s7-17` writes in `components/scripted/`; `op-27` deletes the pipes of the older data path in `lib/src`.
Nobody else writes in `graph-flow/`. You write ONLY there.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A logged graph keeps every step in its store, so that a new process goes on from what the store has (rules
L4, A16, LG4, LG5 of `lib/spec/rules/computation-graph.md`; models `lib/spec/lcg.qnt` and
`lib/spec/graph_flow_logged.qnt`). The flow core (this crate) can do that inside ONE process:
`GraphFlow::crash(in_graph, stored)` makes the world again from what the store has. A NEW process cannot:
`Flow::logged` and `GraphFlow::logged` refuse a store that is not empty (`FlowError::StoreIsNotEmpty`,
`Logged::first` in `log.rs`). So today a logged graph would lose everything at each start of the program.

In the models the end of the process IS the action `crash`: there is no other action for it. So a flow that
is made from a store with data must be, for everything that a caller can see, the flow that ran before and
then crashed. The difference is what the flow kept only in memory across a crash, and a new process does
not have: `born` (`graph_flow.rs`), and in `Logged` (`log.rs`) `accepted`, `erased`, `former`, the number of
the last write, and the Graph Time of the world. Each of them gets its value from the store and the graph
(below), and nothing else.

Read first, completely: `<work>/.overhaul/surveys/stage-7.md` (read only: sections 2.5, 2.7, the row
of step 4 in section 4, and 5.4, 5.5, 5.8, 5.9, 5.10; where it and the code differ, the code is right); the
brief and the tests of the step before you: `<work>/.overhaul/briefs/stage-7-step-3.md` and
`graph-flow/tests/flow/logged_changes.rs`; the root `AGENTS.md` and `lib/spec/AGENTS.md`; the rules L1 to L6,
A14 to A16, LG1 to LG6, C8, C9, G6; `lib/spec/graph_flow_logged.qnt`: the header and the actions `crash`,
`follow` (with `keeps`, `born`, `released`, `begunAgain`) and `request`; `lib/spec/lcg.qnt`: `crash`, `logged`,
`restarted`; `graph-flow/src/{log, stored, world, graph_flow, flow, graph}.rs`.

**Before you write a line, read the model's actions named above.** Two briefs of this stage were wrong about
what the model allows, and each time the engineer who read the model first caught it. If a sentence below is
not what the model does, STOP and tell `main` with the lines of the model. You add no action that the models
do not have, and you change no model, property or rule.

## What to build

1. **A beginning from a store with data.** One constructor for the logged form, of `Flow` and of `GraphFlow`
   (a new function, or `logged` that takes a store with data: choose the form that is smaller for the
   caller and say why). The caller gives: the graph of the definition as it is NOW, the `Logging`, what the
   store has (`Stored`), the Graph Time of its clock, and what `crash` needs (`in_graph`). The graph as it
   wakes up is the first write of the new flow, as after a crash, and nothing happens before the store has
   it. A store that is empty behaves as `logged` does today. A store that is not the whole graph is refused
   as `crash` refuses it.
2. **The values that only memory had.** These are decided by `main` from the rules; check each against the
   model, and tell `main` if the model says otherwise:
   - *Graph Time (C8).* The larger of the caller's clock and `Stored::graph_time`: it is never turned back.
     The time that the process was down is time that has passed, with no rule of its own: a window of a join
     that was open is over or not as after any other wait (what `World::awake` does after a crash).
   - *`accepted` of a source (L3).* What the store has of it (`StoredComponent::made`). The flow cannot know
     what the last process answered. A source that must not send a change twice keeps its position in its
     own state, in the same step as the push; that is the source's matter, not the flow's.
   - *`born` (LG2, LG3, LG4).* It is not stored and needs no store: derive it from what the store has, so
     that exactly the components for which the model's `keeps` held go on with their data, and every other
     one begins. Write the rule that you derive into the documentation of the constructor, with the model's
     lines. The case `lg4_a_component_whose_beginning_is_not_stored_begins_with_the_same_epoch` must come
     out the same in a new process as in one process.
   - *`former`, `erased`, the number of the last write.* A new flow counts its writes from 1 (the caller
     maps them to the numbers of its store). What `former` and `erased` knew comes from point 3.
3. **A definition that is not what the store has.** The process was down, or it ended between a change of
   the definition and its write (LG5: the configuration store keeps the definition at once, and the line
   has it later or never). The cases, each with a test:
   - The graph has a component and the store has nothing of it: it begins (LG4), as one that is added.
   - The store has a component and the graph does not: what the store has of it is released by the first
     write, and its epoch stays in `Stored::epochs` (LG3, C9). The places of this crate are numbers of one
     process, and the caller maps its lasting ids to them. So decide HOW the caller names a component that
     the store has and its definition lacks (for example: its graph has the place, and `in_graph` does not
     have it, as with `crash`), make it possible, and show the call.
   - `Stored::epochs` has an epoch for a component that the graph has again: it begins with a higher epoch,
     so no id of a record comes twice (C9; the last step built this for one process).
   - A reader that has run, and whose stored positions are not for the connections that the graph has for
     it now (an input was added or taken away while the process was down; or the erasure before a change of
     inputs never reached the store): it does not go on with data that was made from other inputs. It begins
     again (G6), and what a source has taken from the outside (`made`) stays. This is the answer that the
     last step gave for a crash that takes back an erasure (`erased` in `log.rs`, and its tests): a new
     process has no `erased`, so it finds the same fact by comparing the stored positions with the graph.
     Say exactly what is compared, and what happens to a reader that has never run.
   - Not decided by the models, so leave it and list what you met: a place that a component of another
     kind has now; a rename; a store that was written with another `ahead`.
4. **The test that matters most: a new process is a crash.** In the random scripts of the logged form
   (`random_scripts.rs`, `random_states.rs`, and the scripts of `logged_changes.rs`): at chosen and at random
   moments, also between a write and its answer and in the middle of an action at `ahead` zero, take what
   the store has and the graph. (a) Crash the flow that ran. (b) Make a new flow from the store. Run the
   same rest of the script on both, and compare everything that a caller can see: the world, each outcome,
   each write but for its number, the properties after every step. Write down, in the test file, the list
   of what may differ and why (it should be empty or nearly: `born` of a component whose beginning the
   store lacks is the kind of case to look at). Every difference that is not on that list is a defect of the
   constructor, or of `crash`; tell `main` which.

## Tests

- Every test of the crate passes; no test is deleted; a test whose call changes form keeps its assertions.
- New, in `graph-flow/tests/flow/logged_begins.rs`, each named after its rule so that `rule_tests.py` counts
  it: `l4_a_new_process_goes_on_from_what_the_store_has`; `lg4_in_a_new_process_each_component_is_built_and_goes_on`;
  `lg4_a_component_whose_beginning_is_not_stored_begins_with_the_same_epoch_in_a_new_process`;
  `a16_a_change_that_the_store_does_not_have_is_pushed_again_with_its_old_number`;
  `a16_a_load_that_was_cut_begins_again_in_a_new_process`;
  `lg3_lg5_a_component_that_left_while_the_process_was_down_is_released_by_the_first_write`;
  `c9_no_epoch_comes_twice_across_processes`; `c8_the_graph_time_of_a_new_process_is_never_before_the_stored_one`;
  `g6_a_reader_whose_inputs_changed_while_the_process_was_down_begins_again`; a graph of five components
  in which, while the process is down, one leaves, one comes and one gets another input; each at `ahead` 0
  and 2. Break your new code by hand in at least eight ways and see that a test catches each (list them).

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
  `python3 lib/spec/overhaul/timed.py --label s7-4-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-4/`. While you work use `cargo check --locked -p drasi-graph-flow --tests` and only the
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
  `cargo check --locked -p drasi-graph-runner --tests` (the runner must still compile),
  `cargo doc --locked -p drasi-graph-flow --no-deps`, `python3 lib/spec/overhaul/rule_tests.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The call of the new constructor in one line, as the runner will use it, and how the caller names a component that the store has and the definition lacks. The rule for `born`, with the lines of the model. For each sentence of point 2 and 3: built as written, or not and why. The list of what may differ between a new process and a crash. The cases that the models do not decide and that you met. The ways in which you broke the code and the test that caught each. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 200 minutes.
