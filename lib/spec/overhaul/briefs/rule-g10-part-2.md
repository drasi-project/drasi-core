# Rule G10, part 2: the runner lets a reader wait for the object of a sender

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vh/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Two engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=9 NEXTEST_TEST_THREADS=9` (half of the machine for your builds and your tests).
Your name for messages and labels is `g10b`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer of stage 6 (`s6-6`) works in `lib/`. You change nothing in `lib/`.
- Nobody else writes in `graph-runner/` or `graph-flow/` now. A drafter reads another copy.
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

**This step makes** the runner follow G10 (part 2 of 3). Part 1, the flow core, is in your copy. Part 3 (what
a host reads through DrasiLib) is another engineer's, after you.


## What is there

**Runner, `graph-runner/src/`**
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

**What part 1 gave you** (`graph-flow/`, in your copy; you do not change it)
- `Reason::SenderHasNoObject`: the answer of `GraphFlow::begin`, and of `finish_load` for a component with a
  provider, while a sender has no object. It carries no sender, as no other `Reason` does, and its
  `waits_for_the_store` is false. It is an answer, not a fault: the flow has changed nothing.
- `GraphFlow::senders_without_an_object(&self, component: ComponentId) -> Result<BTreeSet<ComponentId>, FlowError>`:
  empty when the component has its place (phase `Ready`) or loads from its inputs. It does not look at the
  state or the switch of the component.
- `begin` or `finish_load` on a component that is still in phase `New` or `Loading` can answer
  `SenderHasNoObject` before `SwitchedOff`, `Failed` or `OtherStart`. In a logged graph a missing object is
  named before `SenderNotStored`.
- Three tests of the runner are red in your copy before your first line, all with
  `Refused { action: Begin, reason: SenderHasNoObject }`: `replan::k2_a_plan_that_the_flow_cannot_take_changes_nothing`,
  `scope::run_and_a_step_are_in_the_scope_of_their_component`, `switch::g2_a_reader_can_run_before_its_sender_is_built`.
  They are yours: after task 7 each must pass, or its assertion follows G10 (say which, and why, in the report).

**What stage 7, step 11 gave you** (the wait of a reaction for the store, in your copy)
- A component that cannot begin although nothing in the graph holds it back has a mark with its cause:
  `Node::not_yet: Option<NotYet>` (`NotYet` is in `graph-runner/src/world/edges.rs`), today with one variant,
  `NotYet::SendersNotStored` (A15). `begin` of the flow answers `Reason::SenderNotStored` only when no other
  cause but room on the line is left; then the reaction gets the mark, and one `Event::Ready` is told later.
- While a reader has that mark, `World::may_send(sender)` (`world/on_the_line.rs`) is false for a new push,
  step or notice of its senders, as at a full line. Each answer of the store and each `settle` works the
  mark out again. That mark always implies a write on the line, so an answer always comes and wakes it.
- The engineer of step 11 wrote for you: "add a variant to `NotYet` and set it in `begins`; only
  `SendersNotStored` holds senders, and the new cause needs its own wake if no write is on the line."
  The wake of the new cause is the `settle` after the `follow` that gives the last sender its object. Check
  where the mark is set and cleared today: step 11 needed it only with a log, and G10 is for a memory graph
  too.
- `begins_to_load` does not handle `SenderNotStored` from `open_streams`. That is stage 7, step 12, not you.
- A push that the graph took is answered by the store alone, and `Runner::idle` counts a push that waits for
  room. Neither changes with G10.

## Tasks

**Part 2: `graph-runner/`.** Files: `src/world.rs`, `src/world/load.rs`, `src/world/idle.rs`, `src/runner.rs`,
`src/watch.rs`, tests.
7. **A wait is no error** (the actions `begin` and `finishLoad`). A component that starts empty and waits stays in
   `Doing::Starts`, and `settle` goes on with the others. When the last sender gets its object, the component
   takes its place in the same call, and no controller has to ask.
8. **A loaded component waits too.** When the data of a provider is all read and a sender has no object, the
   runner keeps the load as complete and takes the place in a later `settle`. The provider is not asked again,
   and no step runs twice. A stop, a failure or a new object during the wait ends it as it ends a load today.
9. **`Runner::idle` returns during the wait** (`busyFlow`, `atRest`), for both ways to start. A drain ends at
   once (`noDrainIsStuck`, A12). The rustdoc of `Runner::idle` says so.
10. **The cause** (I3). `ComponentFlow` names the senders without an object, by the ids of the controller. The
    hidden sender of notices is never among them.


## Decided for you

- The rule and its price: G10 in `lib/spec/rules/computation-graph.md`, register line 104 (owner, 2026-12-30).
- "A component that has its place on `disk` keeps it. One that has none waits until each of its senders is
  built again (G10)" (LG4). "A sender that has only a staged object has no object yet (G10)" (UF3).
- Choice 35 kept the code as it was "until he answers". He has answered: the marked test becomes ordinary.
- **One way to wait in `settle`, two causes.** Step 11 made the wait of a reaction for the store one that
  names its cause. The wait for an object uses the same way, with its own cause. Do not build a second one.
- **In a logged graph the object comes first.** While a sender has no object the answer is
  `SenderHasNoObject`, and then no sender is held: step 11 holds the senders of a reaction only while the
  store is the ONLY cause. When the last object is there, the next question can answer `SenderNotStored`,
  and step 11's rule holds from then.
- **What a sender sees of a reader that waits for an object stays `Activity::Loading`** (S7): the models have
  no word for it, and the reader has not its starting place yet. Correct the doc comment of that variant in
  `components/contracts/src/contract/flow.rs` so that it says both (it loads its starting data, B5, or it
  waits to take its place, G10). That one comment is the only change outside `graph-runner/`.
- **A load is done at the end of its data, and a reader is ready when it has its place.** The load of a
  reader with a provider is told as done (`LoadOutcome::Done`) when the data is all read, also while a
  sender has no object. `Event::Ready` is told with the place, once.
- **The cause is a new field of `ComponentFlow`**: the senders without an object, by the ids of the
  controller, empty when the component has its place. `ComponentFlow` is built only in
  `graph-runner/src/world.rs`, so `lib/` compiles unchanged; part 3 reads the field.
- A component "has an object" as `GraphFlow` knows it. The runner must not report a staged object as the
  object of its component (UF3).

## Not in this step

- A change of a model, a property or a rule. If the code cannot follow one, stop and tell `main`.
- A change in `graph-flow/`. If part 1 lacks something, stop that task and tell `main`.
- Part 3: what a host reads (`ComponentInfo`, the component log), `DrasiLib::idle`, `lib/AGENTS.md`.
- The runner on a logged graph that begins from its store or follows a crash: stage 7, step 13. It must report
  "no object" for each component after a crash; the guard of part 1 then does the rest.
- A component that loads its starting data in a logged graph: stage 7, step 12.

## Tests

In `graph-runner/tests/runner/start.rs` (T8, T9) and `idle.rs` (T10):
- T8 `g10_a_reader_that_starts_empty_takes_its_place_when_its_last_sender_is_built`: `Event::Ready` comes
  once, other components go on meanwhile, `flow_of` names the sender and then nobody (I3).
- T9 `g10_b3_a_loaded_reader_waits_and_is_not_loaded_again`: also with a stop during the wait.
- T10 `g10_idle_returns_while_a_reader_waits_for_the_object_of_a_sender`: started empty, and loaded.
- The three tests that part 1 turned red (above).
- T10b `g10_a15_a_reaction_waits_for_the_object_first_and_then_for_the_store`: a logged graph; while `orders`
  has no object no sender is held; with the object, the reaction waits for the store as step 11 built it.
Comparison with the models: `Observed` and the replay of the runner's tests on the model go on as they are;
say in the report if a replay needed a change.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label g10b-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/g10b/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`; delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-graph-flow --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-graph-runner`, `cargo check --locked --workspace --tests`,
  `python3 lib/spec/overhaul/rule_tests.py` (G10 must have a test). The new tests 20 times in a row:
  `cargo nextest run --locked -p drasi-graph-runner -E 'test(/g10_/)' --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. The name and type of the new field of `ComponentFlow`, as part 3 will read it. How `settle` holds the two waits. What happened to each of the three tests that were red. Each existing test whose assertion changed, with why. What `lib/` shows of the wait before part 3 (run `cargo nextest run --locked -p drasi-lib -E 'test(/flow_at_a_component/) | test(/idle/)'` once and give its summary line). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
