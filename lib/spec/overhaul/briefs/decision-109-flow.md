# Decisions 109 to 111: the flow core follows the models

STEP 109-flow: a sender that leaves the graph for good holds no reader back. Each new property of the flow models has its
function in the tests of `drasi-graph-flow`, each example graph has its runs from the models as they are now, and the
random scripts stop what a change stops in both ways.

It comes when the text of the models for the decisions 109 to 111 is accepted (`model-decision-109.md`), and it is
committed together with that text: until then five tests of `drasi-graph-flow` fail, because they read the models.

You work in `<checkout>`, which the primary names. You are the only writer in it. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`,
`clean` or `worktree`.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.

## Read first

- `lib/spec/AGENTS.md`, all of it.
- Line 109 of `lib/spec/rules/decisions.md`, and P5, S1, A12, G4 and G5 in `lib/spec/rules/computation-graph.md`; in
  `choices.md` "Decision 109: what follows from it and is not in his words", point 1.
- `lib/tests/management/how_a_change_stops.rs`, above all the two ignored tests.
- `git diff -- lib/spec/graph_flow.qnt lib/spec/graph_flow_logged.qnt lib/spec/component_state.qnt`, or the last commit of
  these files when they are committed already.
- The heads of `graph-flow/tests/runs/make_runs.py`, `graph-flow/tests/flow/properties.rs`, `joint_run.rs`,
  `random_states.rs` and `random_scripts.rs`.

The example: `orders` -> `big-orders` -> `email`.

## The fault

One change removes `big-orders` and `rush-orders`, and `all-orders`, which reads both, stays. `rush-orders` has finished,
and `big-orders` still works on three orders. By the single rule (S1) a reader processes only what was logged before the
first of its senders ceased, and then it waits for that sender (`limit` and `sender_ceased` in `graph-flow/src/world.rs`).
So `all-orders` gets none of the three results, and its own drain is over at once. But `rush-orders` does not come back.
In the models a component that leaves does not count there from the moment when it is switched off (not while it only
waits: until then it can send a record with an earlier Graph Time, and a join must not overtake that).

The same for a reader that stays and has stopped because its sender left (the second look at the models, 2027-01-01). One
change removes `orders` and `rush-orders`, and `big-orders`, which reads `orders`, stays and has stopped first. Nothing more
comes from it until `orders` is there again and `big-orders` has restarted completely. So `email`, which reads `big-orders` and
`rush-orders`, still gets the last result of `rush-orders`. In the models that is one set, `leaves`, and one question, `isOver`
(`mcg.qnt`, `lcg.qnt`): the component is in the set, and it is off or has to restart completely. `ceasedFor` asks it for each
IN port.

## Tasks

0. **The flow core, the runner and the graph.** This is the step; the other tasks keep the tests true to the models. (a) The
   state of a component in `graph-flow/src/world.rs` says that it, or a sender of it, leaves for good; `limit` and
   `sender_ceased` leave it out as `isOver` and `ceasedFor` do. The call that sets it is beside `changed` and
   `follow` in `graph_flow.rs`, and one takes it back, for a component that stays after all. Look at what else reads
   whether a sender has ceased: `Doing`, the cause of a wait, `idle`. (b) `graph-runner/`: the runner passes both on, and
   the logged graph follows the models on what a crash leaves of it. (c) In `lib/src/graph/engine/controller/` the place
   is where a pass begins to remove (`operations.leaving.extend` in `reconcile/execute.rs`), and where a removal is taken
   back (`Operations::stay`); a component at rest that is removed counts as well. Only these lines there: line A works in
   the same folder. (d) Take the `#[ignore]` off the two tests.
1. **The properties.** `every_property_of_the_flow_with_states_has_its_function` and the same test of the logged flow
   name what is missing. Write each as the model has it, with the same parts in the same order: the properties into
   `WITH_STATES` and `LOGGED_WITH_STATES`, the witnesses into the lists of the witnesses. What a property reads and the
   flow does not say (that a change cut the work of a component, and where it stood then) comes from the run or from the
   host of the random scripts, never from the code under test. `NOT_OF_THE_FLOW` names a number of properties of
   `component_state.qnt`: correct the number.
2. **The runs.** Write the runs of `graph_flow`, `graph_flow_logged` and `unit_flow` again with `make_runs.py`, and add the
   new example graphs to the lists in `replay.rs`. In the older runs a reader stopped in the step in which the removal of
   its sender began; now it runs on until the sender has finished. Runs of a graph in which nothing is removed need not
   change: when the script gives the same runs, keep the files. Look at what the kept runs of the new graphs have in them:
   a removal with each way, a reader that runs on while its sender drains, a reader of two senders that leave, and a
   sender whose `stop` has failed for good. When a kept run lacks one of these, make the script look for it
   (`situations`, `LATE`, `IN_A_DRAIN`).
3. **The random scripts.** `Host` in `random_states.rs` stands for the graph. Today a reader of a component that left the
   graph stops with a drain. It gets the two ways of a change, and with drain-then-stop what leaves finishes from the
   senders to the readers: a removed component, and a reader of one, drains when each of its senders that leave has
   finished. Each script says for each change which way it takes.
4. **Show that each new function can fail**, once for each, with one wrong step in the host or in a run.

5. **Only if the time is left: the size of a buffer at any time** (S8; found on 2027-01-01 by comparing the models with the code). A component can
   change the size of its buffer at any time but while it is in error (`canResize` in `mcg.qnt`). `GraphFlow::resize`
   asks for more: data must flow through the component now. So `orders`, which a person has switched off, and `big-orders`,
   which waits for a sender, are refused. They are not any more. A reader can lose its place at a smaller size in these
   states too (S3). The end of `s8_a_component_makes_its_buffer_larger_and_smaller` (`graph-runner/tests/runner/sender.rs`)
   asks for the refusal: turn it, and add the waiting component. Correct the sentences that say it (the head of
   `graph-flow/src/lib.rs`, the documentation of `OutPort::resize`). Look at a logged graph, where the size is a part of
   what the log has.

You may change: `graph-flow/`, `graph-runner/`, in `lib/src/graph/engine/controller/` the lines that task 0 names,
`lib/tests/management/how_a_change_stops.rs` (the two `#[ignore]`), and a line of `lib/AGENTS.md` that your change makes
untrue. Never a model or a rules page. When a run does not replay, or a property fails on the code for another reason than
task 0, that is a finding: report it with the shortest run, and do not repair it.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-flow` | `cargo clippy --locked -p drasi-graph-flow -p drasi-graph-runner -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `flow-tests` | `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner --no-fail-fast` | all pass |
| `lib-and-kit-tests`, `conformance` | `python3 lib/spec/conformance.py`, which runs the tests of `drasi-lib` and of the test graph | passed, 0 known differences, 0 not allowed |
| `new-tests` | the two tests, and each new one, 50 runs of `repeat.py` with 16 at once | 0 failed |
| `speed` | the benchmark of the runner (`graph-runner/benches/speed/`, its head says how), before and after | no case more than 2 in 100 slower |
| `long-runs` | `make_runs.py --out <a folder outside the repository> --samples 300 --seed 0x100 --all` for the three models, then the replay with `DRASI_FLOW_RUNS` | all pass |
| `long-scripts` | the random scripts of `random_states.rs` with ten times as many seeds as they have (its head says how) | all pass |

A fault that you meet beside your tasks is one line in your report: no test, no search for its cause.

Stop after 120 minutes of wall time and report where you are. When task 0 alone takes longer than an hour, end with it:
the tasks 1 to 4 are then a step of their own. The report: what changed, the summary lines, each new
property with the wrong step that it saw, which files of runs changed and why, what each new graph's runs contain, your own
decisions, and what you found and did not repair.
