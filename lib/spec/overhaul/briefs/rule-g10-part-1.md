# Rule G10, part 1: the flow core holds a reader back until each sender has an object

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vd/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Your name for messages and labels is `g10a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-11` works in `graph-runner/` and in the scripted store. `s6-6` works in `lib/`. You change nothing
  in either.
- Nobody else writes in `graph-flow/` now.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What this step is
Running example: the source `orders` sends to `big-orders` and to the reaction `audit`. `audit` starts empty.

**Today.** `audit` is built and started before `orders` has an object. It takes its place at once. Then
`orders` is built. A new object begins its output again, so each reader that has a place loses it and restarts
completely (G6, B7). The first object of `orders` restarts `audit`, and `audit` had nothing to lose.

**The design** (G10, register line 104). A component that does not load from its inputs (B1, B3) takes its
place on them (A9) only when each of its senders has an object NOW. Until then it reads nothing, also from a
sender that runs, and the graph names the sender without an object (G7). A LATER new object of a sender that
lost its data still restarts its readers. The price: a reader of two senders waits until both have an object.

In `lib/spec/graph_flow.qnt`: `withoutAnObject`, `waitsForAnObject`, and the two actions `begin` and `finishLoad`
(part of `dataStep`). `graph_flow_logged.qnt` has the same two, `unit_flow.qnt` has `begin`. Four
invariants: I1 `aPlaceIsTakenOnlyWhenEachSenderHasAnObject`, I2 `theFirstObjectOfASenderRestartsNoReader`, I3
`aWaitForAnObjectHasThatSenderAsItsCause`, I4 `theNoticeGoesOnAlsoDuringAWaitForAnObject`.

**This step makes** the flow core follow G10 (part 1 of 3). The runner (part 2) and what a host reads (part
3) are another engineer's, after you.


## What is there

**Flow core, `graph-flow/src/`**
- `flow.rs`: `Flow::begin` and `Flow::finish_load` give the place. `Flow` alone does not know objects.
- `graph_flow.rs`: `GraphFlow` joins the states and the flow. Its `begin` and `finish_load` check only that
  the flow has followed the states. `Joint::object` is the object that the flow has followed (`g.live`).
- Where the first object restarts a reader: `GraphFlow::follow` finds `ObjectEvent::New`
  (`Joint::object_event`), `Flow::follow` calls `begun_again` of `world.rs`, and `restarted` turns each
  `Place::Placed` into `Place::Lost`. A reader with no place gets nothing. The model's `follow` does the same,
  also after the patch. So this code stays: under G10 no reader has a place at the first object.
- `action.rs`: `Reason` has no reason for a sender without an object.
- Logged graph: `object_event` says `New` only when the component does not keep its data. After
  `GraphFlow::crash` no component has an object; one with a place on `disk` keeps it and never calls `begin`.

**Runner, `graph-runner/src/`** (for your information: part 2 changes it, you do not)
- `world.rs`: `World::settle` asks `begins` for every component after each change that is not a record.
  `begins` calls `flow.begin(at)?`, so a refusal is an error of the whole call. `begins_to_load` shows how a
  refusal becomes a wait: it answers `Ok(false)` for `Reason::SenderHasNoState`.
- `world/load.rs`: `World::finish_load` is called once, by `Work::load_all` in `work/load.rs`, when all the
  data is read. Nobody asks a second time. `Event::Ready` and `LoadOutcome::Done` are told there.
- `world/idle.rs`: a component in `Doing::Starts` is no work. `gets_starting_data` answers yes for a loaded
  reader whose provider works, so with G10 alone `Runner::idle` would never return for it.
- `world/notices.rs`: the hidden sender of notices gets the object of its component, before the component
  does. It never holds the component, and no host knows it.
- `ComponentFlow` (`World::flow_of`) says what a component does, with no cause of a wait.


## Tasks

**Part 1: `graph-flow/`.** Files: `src/graph_flow.rs`, `src/action.rs`, `src/lib.rs`, tests.
1. **The guard** (the actions `begin` and `finishLoad`; I1, I2). `GraphFlow::begin`, and `finish_load` of a component that
   loads from a provider, are refused while a sender has no object. The refusal has a `Reason` of its own, and
   `waits_for_the_store` is false for it. `finish_load` of a component that loads from its inputs is not held.
   `open_streams` is not held: a component with a provider loads during the wait. `Flow` does not change.
2. **The question** (`withoutAnObject`, `waitsForAnObject`; I3). A caller can ask `GraphFlow` for which
   senders a component waits. None when it has its place or loads from its inputs. Each sender comes once.
3. **The logged graph** (LG4, `graph_flow_logged.qnt`). The guard and the question are the same code, on
   `Joint::object`. After `crash` a component with no place on `disk` waits until each sender is built again.
4. **The recorded runs.** First repair `tests/runs/make_runs.py`:
   - `seenNow` of the joined models must say `begin` and `finishLoad` only for a component that does not wait.
     Each guard of `LOGGED_GUARDS` must still match once.
   - Three texts put `g' = g` beside `dataStep`: `STEP_LATE`, `STEP_OF["graph_flow"]` and `STEP_WIDE`.
     `dataStep` now sets `g'` itself.
   - The models have two named actions, `begin` and `finishLoad` (`unit_flow.qnt`: `begin`), so the name and
     the component of such a step are in the trace as for every other action. Check it on one run first.
   Then, from the root of `drasi-core` with the new models in `lib/spec`, run this. It uses `quint run`, the
   simulator; TLC is not needed. `mcg` and `lcg` did not change: keep their runs.
   `python3 graph-flow/tests/runs/make_runs.py --model graph_flow --model graph_flow_logged --model unit_flow`
5. **The lists that tests compare with the models.** `replay.rs`: the new examples `graph_flow_empty_readers`,
   `graph_flow_empty_join`, `graph_flow_logged_empty_readers`, `unit_flow_empty_reader`, in the models' order,
   and `Action::Begin` is no longer left out of "every step". `properties.rs`: I1 to I4 and the new witnesses,
   and "busy" is `busyFlow` (a component that waits is not busy), also in `rest` of `random_states.rs`.
   `actions.rs` and the tables of `src/lib.rs`: up to G10. `names_in` must read the nested `dataStep`.
6. **The exception goes.** `random_states.rs` calls no `begin` that G10 holds back. The ignored test
   `one_change_disturbs_only_what_reads_it_also_before_the_first_object` runs and is green. Not as it stands:
   its `begin` calls are refused now, so it would show nothing. After `orders` is built it lets both readers
   begin, and checks that both have their place and neither restarted. `began_before_its_sender` (`watch.rs`,
   `logged_changes.rs`, `properties.rs`) and `Strict` go, so the default check covers this case too.


## Decided for you

- The rule and its price: G10 in `lib/spec/rules/computation-graph.md`, register line 104 (owner, 2026-12-30).
- "A component that has its place on `disk` keeps it. One that has none waits until each of its senders is
  built again (G10)" (LG4). "A sender that has only a staged object has no object yet (G10)" (UF3).
- Choice 35 kept the code as it was "until he answers". He has answered: the marked test becomes ordinary.
- Your copy HAS the changed models in `lib/spec` (rule G10, register line 104): the three models, the rules
  page, the broken-rule tests and `rules.py` are done and checked by `main`. They are not in the main tree
  yet. You change NO file under `lib/spec`. Read G10 on the rules page and the two actions in the models
  first. The tests of `graph-flow/` read `lib/spec/*.qnt` and the recorded runs, so some are red before your
  first line: take the numbers before you start, and say in the report which were red for the models alone.
- Two reasons at once in a logged graph (a sender has no object; a sender whose output the store does not
  have, A15): the answer names the object first.
- The refusal is an answer, not a fault: it changes nothing in the flow, and the caller asks again after the
  next `follow`. Give the `Reason` a name in the words of the rule (a sender has no object), with the sender
  in it if the other reasons of `Reason` carry what they refuse for.
- A component "has an object" as `GraphFlow` already knows it (`Joint::object`, the model's `g.live`). A
  staged object is no object of its component (UF3): nothing in your code may count one.
- `graph-runner/` is being changed by `s7-11` in another copy, and part 2 of this rule is the next
  engineer's. Do NOT edit `graph-runner/` or `lib/`. With your change alone the runner's `settle` meets a
  refusal that it does not know: that is expected. At the end run `cargo check --locked -p
  drasi-graph-runner --tests` and, if it compiles, its tests once; give in the report where it does not
  compile, or the names of the tests that your change turned red. They are not yours to repair.

## Not in this step

- A change of a model, a property or a rule. If the code cannot follow one, stop and tell `main`.
- Part 2 (the runner: a wait is no error in `settle`, a loaded component waits too, `Runner::idle`, the cause
  in `ComponentFlow`) and part 3 (what a host reads, `DrasiLib::idle`, `lib/AGENTS.md`).
- The runner on a logged graph that begins from its store or follows a crash: stage 7, step 13.

## Tests

In `graph-flow/tests/flow/states.rs` (T1 to T6), `logged_states.rs` (T7) and `random_states.rs`:
- T1 `g10_the_first_object_of_a_sender_restarts_no_reader`: the fault. Two readers start empty and run before
  `orders` is built. Then both take their place, epoch and state unchanged, no restart (I2).
- T2 `g10_a_reader_of_two_senders_waits_until_both_have_an_object`: nothing is read from the one that runs.
- T3 `g10_b2_a_reader_that_loads_from_its_inputs_is_not_held`: it waits under B2 as before.
- T4 `g10_b3_a_reader_with_a_provider_loads_and_takes_its_place_later`: refused at the end only (I1).
- T5 `g10_g5_a_reader_keeps_its_place_when_the_object_of_its_sender_goes`; and G6: a later new object of a
  sender that lost its data restarts it.
- T6 `g10_a_sender_that_loses_its_object_first_holds_the_reader_again`: it waits until the next object (I1).
- T7 `g10_lg4_after_a_crash_only_a_reader_without_a_place_waits`: the other goes on from its place.
And the tests of task 5 and task 6 (the lists against the models; the test that was ignored).


## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label g10a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/g10a/`. While you work use `cargo check --locked -p drasi-graph-flow --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`; delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-flow --no-fail-fast`, `cargo clippy --locked -p drasi-graph-flow --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-flow -- --check`, `cargo test --locked --doc -p drasi-graph-flow`, then `cargo check --locked -p
  drasi-graph-runner --tests` and `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` (to LIST
  what part 2 must repair; red there is expected).
- Never start TLC, `check.py` or `mutants.py`; `quint run` (the simulator, through `make_runs.py`) is yours to use, one run at a time. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. The name of the new `Reason` and the signature of the question (task 2), as part 2 will call them. Which recorded runs you made again, with the command, and whether a run of `mcg` or `lcg` changed (none should). Which tests were red for the changed models alone, before your code. Where `graph-runner/` does not compile or which of its tests your change turned red. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
