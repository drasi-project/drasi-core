# Stage 6, step 5: a new object is built beside the one that runs

YOUR TREE IS A COPY: `<work>/.overhaul/trees/va/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `s6-5`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-9` works in `graph-runner/`. Do not edit that crate; if the runner lacks a call that you need, stop and
  tell `main` with the signature that you need.
- Nobody else writes in `lib/` now. Stage 6, step 4 (one plan for a change) and the repair of a shutdown test
  are IN your copy: read `lib/src/graph/engine/update_plan.rs` and `lib/src/management/updates.rs` first.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What this step is

Running example: `orders` -> `big-orders` -> `email`. A definition changes a setting of `big-orders`, and the
component type answers that the change loses the object (or the data), so `big-orders` needs a new object.

Today (`lib/src/graph/engine/controller/reconcile/execute.rs`, `execute_reserved`): pause, stop and dispose the old object, release
resources, commit, build the new one, start it. `email` gets nothing while the build goes on, and a build
that fails leaves `big-orders` with no object.

The design (rules 35 to 40, 43, 50 and 51 of `lib/spec/rules/drasilib-as-a-unit.md`; the actions `stage` and
`discard` of `lib/spec/unit_change.qnt`; read both before you write a line):

- A node can hold two objects of one component: the ACTIVE one and a STAGED one. They are not peers. The graph
  never runs both.
- The staged object is built and initialized. It is not started, it has no connection, and it does not open
  the data of the component (rule 40).
- The host sees one component with one state, the state of the active object. A staged object does not change
  it: the build of a staged object publishes NO state, no `Creating` (in the model, `stage` leaves the
  lifecycle as it is).
- When the staged object cannot be built in a best-effort change, the active object goes on with its old
  settings, the accepted configuration stays accepted, and the graph does not build it again by itself (the
  model's `stale`); a retry request does.
- A staged object that is not the one that the accepted configuration asks for any more is disposed
  (`discard`), and a new one is built.
- A staged object is not stored and no export has it (rule 51).

THIS STEP makes the place and the build. The NEXT step (stage 6, step 6: another engineer, after you and after
`s6-4`) makes the switch (stop the active object, exchange, start), the new order of a change, the disposal of
the object that was replaced, and the new problem in the list that a host reads. So the order of
`execute_reserved` does NOT change in your step, and no update of a host uses the staged build yet.

## What is there (checked in your copy; check again before you rely on a line)

- `lib/src/graph/engine/controller/instance.rs`: `InstanceSlot { value: Mutex<Option<Instance>>, damaged, .. }` holds ONE `Instance` with
  one `NodeObject`. `InstanceLease` is the taken value.
- `lib/src/graph/engine/controller/states.rs`: `enum Operation { Create, Reconfigure, Start, Process, Stop, Dispose }`.
- `lib/src/graph/engine/controller/launch.rs`: `Operation::Create` builds the object into the lease of the active one and publishes
  `Creating` (`publish_creating_if_pending`, and the launch itself).
- `lib/src/graph/engine/controller/completion.rs`: what the end of each operation does to the slot and to the published state.
- `lib/src/graph/engine/controller/data_flow.rs`: `HeldObject { New(ComponentObject), Back { .. }, WithTheRunner }` says where the one
  object is; `Mailbox::kept` notes the number of a disposed object so that the next `Runner::built` keeps the
  data. `Runner::built(id, object, keeps_data)` of `drasi-graph-runner`, called while the component has an
  object, IS the exchange (stage 6, step 2 tested it); you do not call it for a staged object.
- `lib/src/graph/component_type.rs`, `ContractType::build`: opens the store of the component
  (`indexes.open(store, owner)`) and then builds the object. The graph's side that an object gets belongs to
  the component, not to one object.
- `lib/src/graph/component_stores.rs`: `ComponentStore` is a handle that the graph opens (`open`) and closes
  (`close(erases)`); an object can have the handle before it is open.
- The contract (`components/contracts/src/contract/component.rs`): `build` "opens nothing: `start` does";
  `initialize(&mut self)` gets nothing from the graph.
- The plan of an update is what it loses: `UpdatePlan { loses: Loss, restarts: bool }`
  (`lib/src/management/updates.rs`). `older_words` and `loss_in` in `lib/src/graph/engine/update_plan.rs` give
  it in the words that the controller still reads (`ComponentUpdatePlan`, `Recreate`, `Preserve`). Leave both
  functions and those words as they are: step 6 removes them when the switch reads the plan itself.
- `held_updates` and `waiting_restarts` (the update that a stopped component retains) stay: step 6 decides.
- Since removal step 30 the crate refuses every unused item: `lib/src/lib.rs` has no `allow` line any more.

## Tasks

1. **The second place.** The slot of a node gets a place for a staged object, with the settings (the
   revision or update id) that it was built from. One type says which of the two an operation means; nothing
   outside the slot can take the staged object for the active one. `damaged` stays a fact of the active
   object in this step (step 8 needs it for a kept object; leave room, build nothing for it).
2. **The build beside.** A new operation of the controller (its own variant of `Operation`, with a name of
   the design: the model's word is `stage`) builds and initializes a staged object while the active one is in
   ANY state, Running included. It publishes no state and no `Creating`, it does not touch the lease of the
   active object, and the active object goes on working while it runs: records pass from `orders` through
   `big-orders` to `email` during the build. An `initialize` that fails is a build that fails: the object is
   disposed with `DisposeReason::InitializationFailure` and `StateIntent::Preserve`, as for a first object.
3. **The store opens at the switch, not at the build.** A staged build opens nothing: the open of
   `ContractType::build` moves to a function of its own that the first build calls as before and that the
   switch of step 6 will call. For a FIRST object (no active one) the behavior and the order stay exactly as
   they are today.
4. **A build that fails.** The active object is untouched and the published state does not change. The
   failure is kept at the slot with the update that it was for, so that step 6 can put it in the list; the
   graph does not stage again by itself for the same update (the model's `stale`), and one function clears
   that (step 6 calls it for a retry request and for a newer definition).
5. **A staged object that nobody takes.** (a) A newer staged build for the same node first disposes the
   older staged object: never two. (b) A shutdown of the engine disposes both objects, the staged one with
   `StateIntent::Preserve`, also while a staged build is still running (the build is cancelled or awaited,
   then disposed: no object may be dropped without `dispose`). (c) A node that leaves the graph takes its
   staged object with it: the staged object is disposed, and the data of the component is erased ONCE, by
   the active path as today.
6. **Callers.** If an item that you add has no caller in production code at the end of your step, because
   only the switch of step 6 calls it, put `#[cfg_attr(not(test), allow(dead_code))]` on EXACTLY that item
   with the comment `// Stage 6, step 6 calls this.`, and list each in the report. No `allow` on a module,
   an `impl` or the crate.

## Decided for you (recorded as choices of `main`)

- `initialize` IS called on a staged object before the switch. The models say of a first object that it is
  built and initialized in one step, and a switch has no state `Creating`.
- If you find a component of the build (the scripted ones, `components/continuous-models/query`, the five of
  `lib/src/application/`) that reads its index or its state in `build` or `initialize`, STOP and tell `main`
  with the place: rule 40 and that component then disagree, and this brief does not decide it.

## Not in this step

The switch; the order in `reconcile/execute.rs`; `Mailbox::kept` and the retirement path (`retired_instances`,
`replacement`) stay as they are; the word for the new problem in `lib/src/status.rs`; an open change that keeps
a replaced object; `conformance.py`; anything in `lib/src/management/`; anything a host can call.

## Tests

Unit tests of the crate on `lib/src/test_fixtures/scripted.rs` (only the crate can reach the controller),
in `lib/src/graph/engine/controller/tests/` in a file of their own. Each is named after its rule and drives the staged build through the
controller as step 6 will. Use the gates of the scripted components, never a sleep.

- `u6_a_staged_build_publishes_no_state`: `big-orders` is Running; its staged build stands at a gate; every
  publication from the launch of the build to its end says Running; a record of `orders` reaches `email`
  while the gate is closed.
- `u6_a_staged_object_is_built_and_initialized_and_never_started`: the calls of the staged object are
  `build`, `initialize` and nothing else; it has no connection.
- `u6_a_staged_object_does_not_open_the_store`: a store that counts what is open has one for `big-orders`
  from the first build to the end of the staged build, never two.
- `u6_a_staged_build_that_fails_leaves_the_active_object_running`: for a failing `build` and for a failing
  `initialize` (this one is disposed); the state stays Running, the active object got no hook call, the
  failure is at the slot, and no second staged build begins by itself.
- `u6_a_newer_staged_build_disposes_the_older_staged_object`.
- `u6_a_shutdown_disposes_both_objects`: once with the staged object built, once with its build at a gate.
- `u6_a_component_that_leaves_takes_its_staged_object_with_it`.
- A first object still opens its store before its build and publishes `Creating`: name the existing tests
  that show it, and add one only if none does.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-5-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-5/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the crate refuses it (`lib/src/lib.rs` has no `allow` line since removal step 30). Never
  bring that line back. The only `allow` that this step may add is the one of task 6.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. Each `allow` of task 6, with its item and file. Each function that step 6 must call, with its signature: the staged build, the open of the store, the clearing of a failed build, the take of the staged object for the exchange. What you found about `build` and `initialize` of the components (the STOP point above). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
