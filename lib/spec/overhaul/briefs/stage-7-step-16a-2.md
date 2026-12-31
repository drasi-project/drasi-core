# Stage 7, step 16a, part 2: the runner keeps a component that has no plan at the start

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wh/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s7-16a2`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer makes the engine begin a logged graph on its data. His files are
  `lib/src/graph/engine/controller/data_flow.rs`, `data_flow/logged.rs` and `tests/logged.rs`: that is the
  caller of what you build. In `lib/` you change ONE place: where `whole_graph` (`data_flow/logged.rs`) builds
  the `WholeGraph` value, you give your new field empty. Nothing else in `lib/`.
- One engineer repairs failures in the engine and in `lib/src/management/`, and one writes new test files
  under `lib/tests/management/`. Not your files.
- `graph-flow/` is nobody's now, and you do not change it: no action is added to the flow core that the
  models lack. If a task cannot be done without a change there, STOP that task and tell `main` what is
  missing, with the smallest change that you see.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short: `gr/` = `graph-runner/src/`.

## What this step is
Example: `orders` -> `big-orders` -> `email`, in a logged graph with the store `disk`. The process ends. A new
process begins, and the plugin of `big-orders` is not installed. `big-orders` is in the definition, but
DrasiLib has no plan (`ComponentPlan`) for it now. The same holds when its ports cannot be read, or when it
waits for a change that is being prepared.

**Today.** `Runner::logged` (`gr/runner.rs`) takes `WholeGraph { components, inputs, open_erases }`
(`gr/beginning.rs`), and `World::planned` and `World::begins_from` (`gr/world/from_store.rs`) make the graph
from the plans and the stored rows. What the log has and `components` lacks leaves the log with the first
write (LG3, LG5; `StoredGraph::names_the_rest` in `gr/stored_form.rs` names it for that). So a caller that
leaves `big-orders` out erases its data, and `email` begins again. The engine therefore makes no runner at
all in that case, and every component waits: a rule that this step makes needless.

**The design.** `lib/spec/rules/computation-graph.md`: P10, LG2 to LG5 and L4; in
`lib/spec/graph_flow_logged.qnt` the actions `crash` and `follow`. Read them first. A component of the
definition that cannot be built is Pending: it is in the graph and has no object. Its data stays. A producer
that does not run never changes its subscribers. After a crash the data is as `disk` has it, and each new
object goes on from there. Only a removal erases (LG3).

**This step.** `WholeGraph` says which components of the definition have no plan now. The runner keeps each
one that the log has as a place holder, made from its stored rows. ONE RULE decides every case:

> For the flow, for the store and for every other component, a place holder is a component of the plan
> that is at rest and has no object. The one difference: the runner does not know its plan, so it can get
> no object until a call gives the plan. When the plan comes, the result is the same as if
> `Runner::logged` had had that plan at the start.

So `email` keeps its place on the port of `big-orders` and reads what is still in that buffer; `orders`
pushes on, and `big-orders` has its position on `orders` (and loses it at a full buffer, as a reader at rest
does); and when the plugin is there, `big-orders` goes on with its state, its numbers and its epoch.

## Tasks
1. **The list.** `WholeGraph` gets a field for the components of the definition without a plan (choose the
   name): for each its id, its name and its role. The caller knows these from the definition; the role is
   needed because the flow of a logged graph must know each reaction (L3). `Default` stays, and a caller
   that names none gets exactly what it gets today.
2. **The place holder** is made from the stored rows (`StoredGraph`, `ComponentRows`): its OUT ports are the
   ports that the log has a buffer for, with the stored sizes and records; its state row, its epoch, its
   numbers, the caller's part (`part`) and the sender of its notices, if the log has one. The first write
   and every later write leave its rows as they are, or write them again with the same content: after any
   number of processes without its plan the log has of it what it had before.
3. **Its inputs**, where it reads and where it is read. `WholeGraph.inputs` is all inputs of the definition,
   also those with a place holder at an end. One that the log has (the same four names) is kept as stored,
   with its position. One that the log has and `inputs` lacks goes with the first write, as today (LG3,
   LG5). One that `inputs` names and the log lacks is NOT connected at the start: the runner says which
   ones (in the answer of `Runner::logged`, or in a read; choose), and the caller connects them when the
   plan has come, as after an `add`.
4. **What is not kept.** A component of the list that the log has no state row for: there is nothing to
   keep, it is not in the graph, and it comes with `Runner::add` later. A component of the list that is
   also in `open_erases`: it is erased (LG3). A component that is in `components` and in the list: refuse
   the graph with a typed error, and write nothing.
5. **The plan comes.** A call gives the plan of a place holder (read what `Runner::replan` is for today,
   and say whether you extend it or add a call). With the OUT ports that the place holder has (the same
   names; another size counts as S8 has it at the start, see
   `s8_the_size_of_the_plan_counts_after_a_new_beginning`), it is a component of the plan from then on, and
   `Runner::built(.., true)` goes on from its data. With other OUT ports, or with another role than the
   list said, the same happens as at the start today
   (`g6_ports_that_changed_while_the_process_was_down_begin_again`): it begins again, through the line.
   The call waits for the store as the other calls of a logged graph do (`RunnerError::WaitsForTheStore`,
   `Runner::with_room`): do what `add` does there.
6. **The other calls.** For a place holder each call of `Runner` answers as for a component at rest without
   an object where it can (`remove`, which erases it through the line (LG3); `leaves`, `renamed`, `flow_of`,
   `readers`, `ports_of` with the stored names, `stops`, `pauses`, `rests`), and refuses with one typed
   error where it needs the plan (`built`, `prepares`, `built_with`, `graph_side`, `runs`,
   `settings_changed`, `command`). No call panics, and none erases but `remove`.
7. **The record of the run.** `Observed::Began` has the place holder as a component that is in the graph, so
   that the replay of a test on the model (`replays_and_counts` in the tests) holds as it does today.
8. **The words.** The doc of `WholeGraph`, of `Runner::logged` and of the crate (`gr/lib.rs`, where it shows
   `WholeGraph { components, inputs, open_erases }`) say what a place holder is, in the words above.

## Decided for you
- The place holder is in `graph-runner/` only (`choices.md`, "A logged graph with data", pick 2).
- The role and the name come from the caller. A place holder has no transforms, no window and no way to
  start of its own: it takes no record. What the flow needs of a definition for a component at rest, you
  give with the values of `ComponentPlan::new` for that role, and the real ones come with the plan.
- Where the one rule does not decide a case, invent nothing: leave the data of the component as it is, do
  the least, and name the case in the report.
- A memory graph (`Runner::new`) has no place holder, and nothing changes there.
- When the engine names a component without a plan, and the end of its own rule ("no runner from a part of
  the graph"), are the next small step of another engineer. `kind: logged` stays refused for a host.

## Not in this step
The switch after a restart, an erase that a crash cut, a change of the ports or inputs of a graph that
runs, the waits of the other calls: step 16b. Anything in `lib/` but the one place named above. Any change
of `graph-flow/`, of a model or of a rule.

## Tests
In `graph-runner/tests/runner/begins_from_store.rs`, with its helpers (`stock`, `next_process`, `crashes`,
`goes_on`, `replays_and_counts`; `tests/runner/host.rs` builds the `WholeGraph`). Each test that ends with a
graph that runs replays its record on the model, as the tests there do.
- `lg2_a_component_without_a_plan_keeps_its_data`: the second process has no plan for `big-orders`. After
  the first write the log has every row of `big-orders` that it had. `email` reads what was unread in the
  buffer of `big-orders`, once, and does not begin again. `orders` pushes, and its records stay for
  `big-orders`.
- `lg2_lg4_the_plan_comes_and_the_component_goes_on`: then the plan comes and an object is built with
  `true`. Its state is the one from before, its numbers go on in the same epoch, it takes what `orders`
  pushed meanwhile, and `email` gets each record once.
- `lg2_a_third_process_without_the_plan_keeps_it_too`: two processes without the plan, then one with it.
- `l4_a_crash_at_each_write_with_a_place_holder_leaves_an_earlier_moment`: as
  `l4_a_crash_at_each_write_leaves_an_earlier_moment`, with `big-orders` as a place holder.
- `g6_a_plan_with_other_ports_begins_again`: the plan that comes has another OUT port. The component begins
  again with a new epoch, and its reader follows as at the start today.
- `g9_a_place_holder_that_lost_its_place_fails_at_its_first_start`: `orders` pushes past its buffer while
  `big-orders` has no plan. With the plan and a start it is in error, as a reader that was stopped (G9).
- `lg3_a_place_holder_that_is_removed_is_erased`: `remove` of a place holder; the log has nothing of it
  after the write, and `email` is as after the removal of any sender.
- `lg5_a_component_without_a_plan_that_the_log_lacks_is_not_in_the_graph`: it comes with `add` later.
- `lg5_an_input_that_the_log_lacks_waits_for_the_plan`: the definition has a new input at a place holder.
  It is not connected at the start, the runner says so, and `connect` makes it after the plan.
- `l3_a_reaction_without_a_plan_is_a_reaction`: `email` is the place holder. Nothing is delivered, its
  position stays, and with the plan it gets each record that the store has, once (L3).
- One test for the calls of task 6 that refuse, and one that the graph of task 4 (in both lists) is refused
  with nothing written.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-16a2-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-16a2/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The tests of the beginning 20 times in a row: `cargo nextest run --locked -p drasi-graph-runner -E 'test(/begins_from_store/)' --stress-count 20`.
  Of `drasi-lib` run only what your change reaches while you work: `-E 'test(/logged/)'`. The whole crate runs once, at the end.

## Report (final message, at most 30 lines)

First: the public shape as a caller writes it, in one code block of at most 15 lines: the new field of `WholeGraph`, the call that gives the plan, what says which inputs wait, and each new error. Then, for each call of `Runner`, what it does for a place holder, one line each. Then each case that the one rule did not decide, and what you did. Then the one place in `lib/` that you changed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
