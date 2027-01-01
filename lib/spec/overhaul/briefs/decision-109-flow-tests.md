# Decisions 109 to 111: the tests of the flow core follow the models

STEP 109-flow: each new property of the two joint flow models has its function in the tests of `drasi-graph-flow`, each
example graph has its runs from the models as they are now, and the random scripts stop what a change stops in both ways.

It comes when the text of the models for the decisions 109 to 111 is accepted (`model-decision-109.md`), and it is
committed together with that text: until then five tests of `drasi-graph-flow` fail, because they read the models.

You work in the one checkout, `<checkout>`, branch `main-cg`. You are the only writer of code in it. Nothing is
committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`, and leave every change
that is not yours.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.

## Read first

- `lib/spec/AGENTS.md`, all of it.
- Line 109 of `lib/spec/rules/decisions.md`, and P5, G4 and G5 in `lib/spec/rules/computation-graph.md`.
- `git diff -- lib/spec/graph_flow.qnt lib/spec/graph_flow_logged.qnt lib/spec/component_state.qnt`, or the last commit of
  these files when they are committed already.
- The heads of `graph-flow/tests/runs/make_runs.py`, `graph-flow/tests/flow/properties.rs`, `joint_run.rs`,
  `random_states.rs` and `random_scripts.rs`.

The example: `orders` -> `big-orders` -> `email`.

## Tasks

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
4. **Show that each new function can fail.** For each new property make one wrong step in the host or in a run, see the
   property say so, and put it back. Report the step for each.

You may change: files under `graph-flow/tests/`, and nothing else: not `graph-flow/src/`, never a model. When a run does
not replay, or a property fails on the code, that is a finding: report it with the shortest run, and do not repair it.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-flow` | `cargo clippy --locked -p drasi-graph-flow --all-targets -- -D warnings` | no warning |
| `flow-tests` | `cargo nextest run --locked -p drasi-graph-flow --no-fail-fast` | all pass |
| `long-runs` | `make_runs.py --out <a folder outside the repository> --samples 300 --seed 0x100 --all` for the three models, then the replay with `DRASI_FLOW_RUNS` | all pass |
| `long-scripts` | the random scripts of `random_states.rs` with ten times as many seeds as they have (its head says how) | all pass |

Stop after 90 minutes of wall time and report where you are. The report: what changed, the summary lines, each new
property with the wrong step that it saw, which files of runs changed and why, what each new graph's runs contain, your own
decisions, and what you found and did not repair.
