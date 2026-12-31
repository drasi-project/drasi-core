# A stop of the switch is accepted while a component drains (decision 103, rule F2)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ti/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Other engineers work in other copies at the same time: one repairs faults in
`lib/src/graph/engine/controller/` and in `graph-runner/`. So keep your change in `graph-runner/` and in
`lib/src/` as small as the decision needs, do not move or reformat lines that you do not change, and change
nothing under `lib/src/graph/engine/controller/`. If the decision cannot be met without a change there, stop
and tell `main` what and why. The primary merges your files afterwards, so your report lists them.

## The decision

The owner decided on 2026-12-30 (line 103 of `lib/spec/rules/decisions.md`): "accept a stop while a component
drains". Rule F2 of `lib/spec/rules/computation-graph.md` now ends: "A stop is valid during a drain: it ends
the drain at once, the component gives back what it read and has not processed, and the switch is off."

The models have it already, and you change no model: `lib/spec/mcg.qnt` always had it (`canCommand`,
`commanded`, `halted`); `lib/spec/graph_flow.qnt` and `lib/spec/graph_flow_logged.qnt` have it since today
(action `command`: a stop is also valid when the flow of the component is `Draining`; the check
`aComponentThatTheUserStoppedIsOff`; the witness `noStopEndsADrain`; the examples `graph_flow_drain_stop` and
`graph_flow_logged_drain_stop`). Read these places first, and Part 3 of `decisions.md`, the section "What
Claude added when the models took line 103": the decision is about a drain that the user asked for on a
Running component. A stop of the switch that comes while the graph stops the component (it is Stopping and
drains for that stop) is accepted, the switch is off for later, and that drain goes on: G3 and G4 are unchanged.

Read also: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules), `graph-flow/README.md`
or the crate docs of `graph-flow/src/lib.rs` and `graph-runner/src/lib.rs` (the table of refusals).

The running example: `orders` sends to `big-orders`. The user says `set_flow("big-orders", Flow::Drain)` and,
while `big-orders` still has records from before the drain to process, `set_flow("big-orders", Flow::Off)`.

## What the code does today

- `graph-flow/src/graph_flow.rs`, `GraphFlow::command`: refuses with `Reason::SwitchIsThere` when the switch of
  the user is off already, and a drain sets it off, so a stop during a drain is refused. `Flow::command`
  (`graph-flow/src/flow.rs`, the flow alone) allows it.
- `graph-runner`: `RunnerError::SwitchIsThere`; `World::command`, and a command that is put off while a step is
  open (`world/commit.rs`, `PutOff::Command`).
- `lib/src/lib_core/api.rs`, `DrasiLib::set_flow`: answers `DrasiError::InvalidState` ("... drains, and its
  switch is off after that") for `Flow::Off` during a drain, and its rustdoc says so.

## The work, tests first

1. Flow core (`graph-flow`). A test of `GraphFlow` in `tests/flow/` that fails today: a Running component drains
   with records from before the drain still to process, a stop is accepted, the flow is `Off` at once, what it
   had read and not processed is given back (its place is as before those records), and a later start goes on
   from there with every record once and in order. A second one: the component is Stopping and drains for a
   stop of the graph, a stop of the switch is accepted, the drain goes on, `stop` returns after it, and the
   switch is off when the component runs again. Then change `GraphFlow::command` as the action `command` of the
   two joined models says, for the memory graph and the logged graph (`L::LOGGED`). Keep the refusal of a stop
   when the switch is off and nothing drains, and of a drain when the switch is not on
   (`g3_a_command_that_the_switch_does_not_allow_is_refused` changes only where the decision changes it).
2. The checks of the models in the tests of the flow core: the random tests (`tests/flow/random_states.rs`,
   `random_scripts.rs` and what they share) hold the properties of the models. Add
   `aComponentThatTheUserStoppedIsOff` in the same way the other properties are there, and make sure the
   random scripts can give a stop during a drain (the guard of the script generator probably mirrors the old
   guard). Say how many of the random runs reach a stop that cuts a drain; if none, aim the generator.
3. The recorded runs: `python3 graph-flow/tests/runs/make_runs.py` writes the runs of the models again (it
   needs only `quint`, the simulator; never start TLC or `check.py`). The two new examples get their files; the
   replay tests (`replay::`) pass on all files. If the plain random runs of the script do not reach a stop
   during a drain (the engineer who prepared the model change needed aimed steps), say so; do not change the
   script's way of judging.
4. Runner (`graph-runner`). A test in `tests/runner/` first: with real tasks, `big-orders` drains with records
   waiting, a stop is accepted, the work of `big-orders` ends at once with nothing processed after the stop
   except a step that was open and commits (one step is one transaction: a command that comes during an open
   step has its effect after that step, as today), and the event and the state that a host sees are those of
   a stop (the switch is off; no `Drained` end is told). Then the change, as small as it can be. Correct the
   table of refusals in the crate docs.
5. The library. A test through the public API first, with the scripted components
   (`lib/tests/management/`, in the file that has the other tests of `set_flow`; name it `f2_…` so that
   `rule_tests.py` counts it): `set_flow(Flow::Drain)` then `set_flow(Flow::Off)` while records wait answers
   `Ok(())`, the component is Running with its switch off and has processed none of the waiting records after
   the stop, `set_flow(Flow::On)` then processes them all once and in order. Use a gate of the scripted
   components to hold the step, no sleep. Then remove the `InvalidState` answer and correct the rustdoc of
   `set_flow`. Find every other test and doc line in the workspace that states the old refusal
   (`grep -rn "drains" lib/src lib/tests graph-runner graph-flow components/scripted lib/AGENTS.md`), and
   correct each to the decision. `lib/spec/overhaul/call-sites.md` is not yours: if it states the old
   refusal, give me the place in your report.

NOT in this step: any other command or request, the question of a sender's first object (finding 3, the test
that is ignored in `tests/flow/random_states.rs` stays ignored), metrics, the older form.

## Rules of the work

- You change no model, property or rule, and no file under `lib/spec/`: report what you find there. No
  test passes by trying again or by a fixed sleep. No formula of a check in the Rust tests is weakened; if a
  Rust check that mirrors a model property fails after the change, find which of code, check or model is
  wrong and report it with the run.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label fsd-<what> -- <command>`. Keep script files in
  `<work>/.overhaul/scratch/flow-stop/`. Run only the tests
  that your change can reach while you work. The model checker runs on this machine at the same time and
  takes about twelve cores, so builds are slower than usual for a while: that is known. If a run's wall time
  is more than three times its processor time and no test in it waits on its own limit, tell `main` at once.
- Once at the end: `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner -p drasi-lib
  --no-fail-fast` (read the numbers before you start from one run of the same command; one story test,
  `story_8_a_graph_in_memory_starts_again_from_the_table`, fails about once in twenty runs at shutdown: that
  fault is known and another engineer has it), `cargo clippy --locked -p drasi-graph-flow -p drasi-graph-runner
  -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-flow -p drasi-graph-runner -p drasi-lib
  -- --check`, `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  and `python3 lib/spec/conformance.py` if it needs no TLC (it reads a record of the tests; if it starts the
  model checker, do not run it and say so).
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people. `lib/AGENTS.md`
  and the root `AGENTS.md`: correct only a sentence that this step makes untrue.

## Report (final message, at most 20 lines)

What a host sees now for the running example (the answers of the three calls, the states). For each of the
five parts: the test that failed first and the files you changed. How many random runs reach a stop that cuts
a drain. Three lists for the merge: changed, added, deleted. The summary line of each final run. Say plainly
what you could not confirm.

Budget: 120 minutes. After 60 minutes send `main` one line: parts done.
