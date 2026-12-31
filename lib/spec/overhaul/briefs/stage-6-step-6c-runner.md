# Stage 6, step 6c, the runner half: an object is exchanged together with its plan and its inputs

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vq/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Four engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-6cr`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-13` works in `graph-runner/` at the same time: `src/{runner,world,lib,error,observed,shared,line}.rs`,
  `src/stored_form*`, `src/world/{epochs,edges,load,on_the_line}.rs`, the test helpers `logged.rs`,
  `one_write.rs` and `observed.rs`, and one branch of `graph-flow/src/flow.rs` and `world.rs` (the beginning
  from a store). So put your code in ONE new file `graph-runner/src/world/exchange.rs` and one new file or
  block in `graph-flow/src/`, and in the files named above add only: the two methods of `Runner`, one `mod`
  line, one entry of `Observed` with its arm in `replays`, and your rows of the table in `lib.rs`.
- Engineers of stage 6 (`s6-6b`, `g10c`) work in `lib/`. You change nothing in `lib/`.
- One engineer (`r82`) writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short names: `gr/` is `graph-runner/src/`, `gf/` is `graph-flow/src/`. G6, B7 and so on are rules of
`lib/spec/rules/computation-graph.md`; "rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`.

## What this step is

Example: `orders` -> `big-orders` -> `email`, a memory graph. A change of the definition gives `big-orders`
a second input, `returns`. Or it gives it another OUT port, transform, buffer size or way to start.
**Today** DrasiLib stops and disposes `big-orders` first and builds the new object after. During the build
nothing runs, and when the build fails `big-orders` has no object at all. The cause is in the runner:
`Runner::built(id, object, keeps_data)` exchanges an object, but it takes no plan and no inputs, and
`Runner::replan` makes another flow definition only by `remove` and `add` of a component without an object.
**The design.** Rule 43: "The graph uses the staged object for every update that needs a new object." Rule
50: when the build fails, the old object goes on. So the new object is built BESIDE the old one, and at the
switch the runner gets the new plan, the new inputs and the new object in ONE step.
- G6: a new object that lost its data begins again: it starts by its way of starting, its output begins
  again with a new epoch, and each of its readers restarts completely (B6, B7, A6).
- H2 (header of `lib/spec/unit_change.qnt`): the switch is one operation of the node: stop, exchange, start.
  P4: what a producer does changes nothing in the state of its readers; a reader stays Running and waits.
- UF1 (`lib/spec/unit_flow.qnt`): a staged object takes no part in the flow.
- No model has a change of ports or connections at a switch: the header of `unit_flow.qnt` lists "A change of
  the connections" under "Abstracted away", as the models leave out `connect` and `disconnect` of today. The
  rules in words above say what must be true after the exchange, and your tests hold the code to them.
**This step** makes two calls of the runner and one operation of the flow core. The step after it
(`lib/`, another engineer) makes DrasiLib use them. You change nothing in `lib/`.

## What is there

- `gr/runner.rs`, `Runner::built(id, object, keeps_data)`: the exchange of today. A refusal gives the object
  back in `NotBuilt` (`gr/object.rs`, with `BuiltObject`). `World::built` (`gr/world.rs`) checks first, then
  empties.
- `Runner::replan` (`gr/world/replan.rs`, `prepares_for`) refuses `HasRun`, `HasLeft`, `OtherRole`,
  `OtherPorts`, and `HasAnObject` for another flow definition. For such a definition it does `remove` and
  `add`, and the node gets a new number. A graph side given before is then dead (`gr/side.rs`).
- `Runner::disconnect` and `connect` reach `GraphFlow::change_inputs` (`gf/graph_flow.rs`). It refuses a
  reader with an object, unless the object is `fresh` and at rest.
- `GraphFlow::remove_component` refuses a component with readers or an object. `email` runs, so `big-orders`
  cannot be removed and added again. No operation of `graph-flow` changes a definition in place.
- `gf/world.rs`, `World::moved(old, new)`: what the flow does when the graph changes under it.
- `gr/world/sender_back.rs` changes the connection of a reader that has an object. It tries on a copy first,
  then reports "no object", moves the connection and reports the object. It needs a reader at rest.
- `Build` (`components/contracts/src/contract/build.rs`) lets an author ask the graph for one thing:
  `index()`. It answers from the plan that the node has (`World::index_of`, `gr/world/commit.rs`): the OLD
  one until the exchange. A new object that needs an index, where the old one needed none, cannot be built.
- `gr/world/notices.rs`, `add_sender_of_notices`: a hidden source for the notice ports, made from the plan.
- Rule G10 is in your copy: a reader takes its place only when each of its senders has an object
  (`World::takes_its_place`, `GraphFlow::senders_without_an_object`).
- `graph-flow/tests/flow/random_scripts.rs` runs random scripts on the flow core and checks the property
  functions of `graph-flow/tests/flow/properties.rs` after each line. `graph-runner/tests/runner/observed.rs`,
  `replays`, takes each `Observed` of a run again on a new flow.

## Tasks

The names are proposals. **The call site comes first**: write, as the controller of DrasiLib will write it,
the three lines "prepare, build the staged object with the side of the prepared plan, exchange", and put
them at the top of your report.

1. **One operation of the flow core changes a definition in place** (`gf/`, near `add_component` and
   `remove_component` of `GraphFlow`): it gives a component that is in the graph other ports, other flow
   settings and other inputs, in one step. It is a change of the GRAPH, like `add_component` and
   `add_connection`, and no step of the data flow: it moves no record and no position by itself. It is for a
   component between two objects (task 3 calls it there). After it:
   - the id, the name and the switch (G3) of the component are as before; its epoch does not go back (C9);
   - it holds no place at any sender, old or new, and no sender keeps a record for it;
   - a reader of an OUT port that stays is still connected to it; what waited for it from before is dropped
     and its place is Lost, so it restarts completely when the component begins again (B7);
   - a reader of an OUT port that the new definition does not have loses that connection, exactly as the
     reader of a sender that leaves the graph does (P5, G5): one rule for both, and no new one;
   - the connections make no cycle (K6), and what `add_component` and `add_connection` refuse is refused.
   Refused in a logged flow (`GraphError`, a new reason or one that fits): that comes with stage 7, step 16.
2. **Prepare.** `Runner::prepares(plan, inputs) -> Result<Prepared, RunnerError>`. It makes every check of the
   new plan and inputs that `add` and `connect` make, for a component that has an object and may run. It
   changes nothing. `Prepared::graph_side()` is the side for the staged build: `index()` answers for the NEW
   plan, and the side is good after the exchange. Before the exchange it can push nothing and take no part in
   the flow (UF1). Dropping `Prepared` leaves no trace.
3. **Exchange.** `Runner::built_with(prepared, object)`: same answers as `built` without the data, and the
   answer for success also gives back the plan and the inputs that the old object had, with the old object
   (the next step of the plan puts an old object back with one more exchange). All refusals come first; then
   nothing has changed and the new object comes back, as in `NotBuilt`. It checks the plan and the inputs
   again, because the graph can have changed since `prepares`. Refused while the component has work, without
   an object, for another role, and in a logged graph.
4. **What is true after the exchange**, in one step under one lock:
   - The component has the new object, plan, inputs, index and transforms, and its state is empty (G6).
   - At no moment did it have no object for any other caller: a reader that takes its place during the
     exchange never sees a sender without an object (G10).
   - Its senders: its old positions are given up. It takes a place at the new senders when it starts, and
     not before (UF1, B1); a new sender that has no object is waited for (G10).
   - Its readers keep their object, and those that run go on running. They restart completely (B7) without
     a call of the controller.
   - A component that names it as bootstrap provider names it still.
   - Its hidden sender of notices has the notice ports of the new plan (C10).
5. **`Observed` has the exchange**, so that `replays` takes a run with it: one new entry and one arm.
6. **The texts of `gr/lib.rs`**: the table of the calls gets both calls. The rows on other sizes, another way
   to start, changed connections and changed ports say what is true now, and so does the text of `replan`:
   it stays as it is, for a component without an object. Add your rows as new lines.

## Decided for you

- **The flow core changes the definition, not the runner** (the draft's open point 1). The other way joins
  reports that are there ("no object", move the connection, "object"), but the flow refuses that for a
  reader that runs, so `email` would be reported as stopped although it runs. `graph-flow/` has one function
  for each action of the models, and beside them the changes of the graph that no model has (`add_component`,
  `remove_component`, `add_connection`, `remove_connection`). Yours is one more of the second kind. Add NO
  step of the data flow.
- **What holds the operation to the rules, since no model does**: (1) for a component whose readers have no
  object, the flow after your operation is the flow after `remove_component`, `add_component` and the
  connections again, apart from the id and the epoch: a test compares the two; (2) your operation is a line
  of the random scripts, so every property function is checked after it, with readers that run too.
- **A sentence of `choices.md` (stage 7, step 12) is about `replan` only**: "a plan that changes the flow of a
  component that has run is refused". `replan` keeps that. The exchange is the way for a component that has
  an object.
- **A memory graph only.** Both new calls and the operation refuse a logged graph.
- **Another engineer (`s7-13`) changes the runner at the same time**: `Options` loses `log`, `Runner::new`
  becomes the runner of a memory graph only, and `Observed` and `replays` get entries for a logged run. Build
  on the code of your copy; `main` joins the two.
- **Known and not yours**: in a memory graph the controller does not tell the runner when an object goes
  and its data stays (`Wired::disposed` in `lib/`). It is a step of its own. Your exchange has no such gap.

## Not in this step

`lib/` (the next step uses your calls). An open change, a kept object and a put-back (steps 8, 9). A logged
graph. Any change of a model, a property or a rule, and any step of the data flow in `graph-flow/`.

## Tests

`graph-flow/tests/flow/changes.rs` (or a new file beside it), for task 1:
- `g6_a_definition_changed_in_place_ends_where_a_removal_and_an_addition_end`: readers without an object.
- `b7_a_running_reader_of_a_port_that_stays_restarts_completely`: its place is Lost, it keeps its object.
- `p5_a_reader_of_a_port_that_goes_is_as_after_its_sender_left`: compared with a sender that leaves.
- `g3_c9_the_switch_stays_and_the_epoch_does_not_go_back`; `k6_a_change_in_place_makes_no_cycle`.
- the random scripts have the operation as a line: say in the report how many scripts took it.
`graph-runner/tests/runner/changes.rs`, each also replayed on the flow core as the tests there are:
- `uf2_g6_a_new_object_comes_with_another_plan_and_other_inputs`: it loads from the new senders only.
- `b7_g6_a_running_reader_restarts_when_its_sender_gets_another_plan`: same object, no call for the reader.
- `uf1_a_prepared_plan_takes_no_part`: prepared and dropped, and the flow is as before.
- `uf2_a_refused_exchange_changes_nothing`: transforms, sizes, inputs, work that goes on, a logged graph.
- `uf3_a_side_from_before_the_exchange_is_good_after_it`; `g3_c9_the_switch_stays_and_the_epoch_grows`.
- `u6_an_object_that_needs_an_index_for_the_first_time_can_be_built`: `index()` answers for the new plan.
- `u6_the_exchange_gives_back_the_old_object_with_its_plan_and_inputs`: a second exchange puts them back.
- `c10_the_notices_follow_the_new_ports`; `g10_a_new_input_without_an_object_is_waited_for`.
Keep every test of `graph-runner/tests/runner/replan.rs`, `sender_back.rs` and `changes.rs` as it is.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-6cr-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-6cr/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`. The two new calls have no user in `lib/` yet: they are public, and your tests use them.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-graph-runner`, `cargo check --locked --workspace --tests`,
  `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps -p drasi-graph-runner -p drasi-graph-flow`,
  `python3 lib/spec/overhaul/rule_tests.py`. The new tests 20 times in a row:
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -E 'test(/in_place/) | test(/exchange/) | test(/another_plan/) | test(/prepared/)' --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The call site first: prepare, build with the side of the prepared plan, exchange, as the controller will write it. The final names and signatures of the two calls and of the operation of the flow core, with every refusal. What you built for each task, in one line each. How the two oracle tests of the operation are made, and how many random scripts took it. What the engineer of the `lib/` half must know (what `Prepared` holds, when it goes stale, what a second exchange with the old object needs). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.

## Added by `main` at 03:29, after a question of the engineer (sent as a message too)

A reader of an OUT port that goes (task 1, fourth point): rule P7 decides. "A connection that does not fit is
accepted. The subscriber is Blocked, and its producer is not held back." So `prepares` is not refused for it.
The operation of the flow core ends a connection only where `remove_connection` would. `built_with` ends the
connection of such a reader whose object is at rest by the way of `gr/world/sender_back.rs` (the reader keeps
its object and is as new for the flow), and it refuses with `ReaderHasAnObject(connection)` while such a
reader is not at rest. Tests: `p7_a_reader_at_rest_of_a_port_that_goes_does_not_hold_its_sender_back`,
`p7_a_running_reader_of_a_port_that_goes_refuses_the_exchange`. If the way of `sender_back` cannot be used
inside the exchange: refuse for every reader with an object that has run, and say what stopped it.
