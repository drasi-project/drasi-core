# Stage 6, step 11b: an all-or-nothing change with an object of the program

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wa/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s6-11b`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Two engineers work under `lib/src/graph/engine/controller/` (the failures of an operation; the one
  store of a logged graph). Change NOTHING there. If a call or a notice of the graph is wrong, tell `main`
  with the smallest case, keep the test (ignored, with a reason line) and go on.
- One engineer writes tests only, in a new file under `lib/tests/management/` (a change while data flows).
  You both add one `mod` line to `lib/tests/management/main.rs`: add only yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


## What this step is
"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "AoN" is all-or-nothing. `mgmt/` is
`lib/src/management/`, `rt/` is `lib/src/management/runtime/`, `ctl/` is `lib/src/graph/engine/controller/`.
The unit models are `lib/spec/drasilib_unit.qnt` and `lib/spec/unit_change.qnt`.

The example: the source `orders`, the continuous model `big-orders`, and the reaction `email`. `big-orders`
can keep its data in the store `disk`. The program built the object of `email` itself, because it holds a
client that only the program has.

```rust
let email = Entry::object(Email::new(client)).input("big-orders").bootstrap(Bootstrap::None);
let change = core.add_reaction("email", email).all_or_nothing(Duration::from_secs(60)).await?;
let ended = core.settled(change.revision).await?.ended;      // Applied, or PutBack with its reason
```
- **Today** the second line is refused, and so is a host's change of its own components. DrasiLib can do AoN
  changes (steps 8, 9b, 10) and can take an object of the program (step 11a), but not both in one request.
- **The design.** Each request says which of the two it is (rule 18). The node of an added component is there
  at once and waits (rule 57). DrasiLib prepares the object as the staged object of that node, and nothing
  reaches the graph (rules 40 and 58; `unit_change.qnt`, action `stage`, property
  `aNewNodeWaitsForItsChange`). A failure, the time limit or a withdrawal puts the change back, and the node
  goes (rules 33, 52, 55, 57; `putBack`, `timeLimit`, `withdraw`). A removal is last (rule 34;
  `removalsAreLast`), so a put-back finds the removed `email` with its object. An object of the program is
  never built again (rule 45; `drasilib_unit.qnt`, `aSuppliedObjectIsNotBuiltAgain`). `accept` there takes
  the objects (`provided`) in both modes.
- **This step** takes the refusals away, closes one gap (task 4), makes the texts true and writes the tests.
- **A later step**, 14, lets an instance that keeps its configuration take an object.

## What is there
The refusal:
- `mgmt/request.rs`, `RequestOptions::request_mode`, is the one place that refuses. It refuses three requests
  at the place `all_or_nothing`: `Request::host`, `Request::make_permanent`, and an `Action::Add` with
  `Beside::Object`. The text is "a request that {..} cannot be `all_or_nothing` in this version; send it as
  best effort". `DrasiLib::request_mode` (`lib/src/lib_core/api.rs`) calls it, also for a preview.
- An AoN **removal** of `email` is not refused today, and no test shows it. An instance that keeps its
  configuration refuses an object (`DrasiLib::may_keep_no_longer`, `api.rs`).

Who holds the object (by reading; no test runs this path with an object of the program):
1. From the acceptance: `Basis::supplied` (`rt/basis.rs`), a `SuppliedObject` with a slot that gives the
   object once (`lib/src/application/supplied.rs`, `Slot::build`).
2. From the build: the staged place of the node. `ctl/open_change.rs` (`plans_for`, `prepares`) asks
   `Operations::stage` (`ctl/staged.rs`), which "builds" (takes the object from the slot) and initializes it.
3. From the apply: the active place (`takes_the_prepared`, used in `ctl/launch.rs`).

Who lets it go:
- `Driver::release_objects` (`rt/driver.rs`) drops an object that nothing took, with no hook. It keeps those
  of the accepted, the applied, the pending and the previous configuration of an open change. It runs at the
  end of each acceptance and of each reconcile that gets that far. `Driver::close` drops what is left.
- `Operations::launch_discard` (`ctl/staged.rs`) calls `dispose(Data::Keep)` on a staged object and then
  drops it, also when its `initialize` failed.
- While a part of `email` is absent, such as a store that its entry names, nothing is built and the object
  stays in `Basis::supplied`. `u7_an_object_that_was_never_initialized_gets_no_dispose` has such an entry.

What cannot be asked of an object that is there:
- `rt/update_planning.rs`, `plan_updates`, refuses a request that changes what `email` is built from.
- If the graph still needs another object, `Slot::build` fails with `ADD_AGAIN` ("the program supplied its
  object, and the graph cannot build another one; remove it and add it again"), and the change is put back.
- `open` in `ctl/open_change.rs` has an older check for this. It asks for `ComponentConstruction::External`.
  An object of the program is a `Factory` since step 11a, so the check does not see it. Leave it: an engineer
  in `ctl/` gets it.

A host's own components:
- `HostChange { owner, put, remove }` (`mgmt/hosted.rs`), sent with `Request::host`, for an owner that the
  builder named (`with_host_owner`). It is a definition: `DefinitionRequest::Host`, compiled by
  `Basis::compile_host` (`rt/hosted.rs`). `put` is a `GraphDefinition`, so it can bring no object.
- `prepare_definition` in `rt/apply.rs` runs the AoN checks (`refused_as_all_or_nothing`,
  `rt/open_change.rs`) for it too.

A gap: `Command::Snapshot` in `rt/serve.rs` and `Management::export_definition` in `lib/src/management.rs`
ask only the accepted configuration (`apply::supplied`) for an object. While an AoN removal of `email` is
open, the accepted configuration has no `email`, but the node and its object are there. So both answer. The
model refuses: `holdsSupplied` in `drasilib_unit.qnt` counts every node, also one that leaves
(`takeSnapshot`, `canExport`, `noSnapshotWithASuppliedObject`).

Two tests in `lib/tests/management/` say the opposite and must turn around:
`u7_an_all_or_nothing_request_with_an_object_is_refused` (`supplied.rs`) and
`u5_a_word_is_refused_where_no_definition_is_sent` (`unit_change.rs`). Helpers: `Report` and
`Email::entry(&report)` in `supplied.rs` record "initialize", "start", "stop", "dispose", "dispose and
erase", "row" and "drop", and can fail a hook; it cannot hold one yet, which some tests need.
`unit_change.rs` has `HOUR`, `withdraw`, `put_back`, `failed`, `ends_after`. In the crate: `one_object` in
`rt/tests/open_change.rs` counts the drops, and `Kept` is a store that can refuse.

## Tasks
1. **A request with an object takes the word.** `add_source`, `add_continuous_model` and `add_reaction` with
   `Entry::object` are accepted with `all_or_nothing(limit)`, `all_or_nothing_default()` and
   `ApplyOptions::change_mode`. A preview opens nothing and drops the object unused.
2. **A host's change takes the word.** `Request::host` is accepted and previewed with it. Its entry in the
   journal has both the owner and the mode. A put-back restores the components of the host and leaves the
   others alone. A second change, of the host or of the user, is refused with `ChangeInProgress` meanwhile.
3. **The object is let go once, in each case:** refused, repeated, previewed, put back before it was
   initialized (dropped, no hook), put back after it was initialized (`dispose` once, then dropped), shut
   down while the change is open (the same two). By reading the code does this already. Prove it with the
   tests. Repair only what a test shows, in `rt/`.
4. **No snapshot and no export while a node holds an object of the program,** also when the accepted
   configuration does not name it any more. Both answer `HoldsSuppliedObject` with the names, until the node
   is gone. (`has_a_supplied_object`, `lib/src/graph/engine/identity.rs`, says yes for an unknown ID.)
5. **The texts are true.** The docs of `ChangeRequest::all_or_nothing` and of `RequestOptions`
   (`mgmt/request.rs`), of `Entry::object` (`components/contracts/src/definition/object.rs`), and the two
   bullets in `lib/AGENTS.md` ("An object of the program", "An all-or-nothing change that is open"). They say
   who holds the object, that a put-back ends it, and that a new request must then bring a new one.
6. **`Request::make_permanent` takes the word too** (pick 7: every request). If that is the removal of
   its refusal and two tests, do it: when the request changes the object of no component, it is carried
   out as it is and there is nothing to put back. If it needs more, leave the refusal, and say in the report
   what it needs.
7. **Nothing under `ctl/` changes.** By reading, nothing there must. Two other engineers repair failures
   there. If a test shows a fault there, report it with the test and do not repair it.

## Decided for you
- "Every request takes the all-or-nothing word (rule 18), also one for a host's own components: step 11b"
  (choices.md, "An object of the program (stage 6, step 11): ten picks", pick 7).
- "One object for each `add_` request, as the page shows, and several in a builder" (pick 8). So an AoN
  change brings at most one object. No test sends two: beside other changes, `email` is there already.
- "An object that was never initialized is dropped and gets no `dispose`", also after a put-back (pick 2).
- The only change of an object that is there is its removal (pick 1). `sendable` in the model says the same.
- An instance that keeps its configuration refuses an object until step 14 (pick 5; plan.md, step 11).
- "An object that a program supplied takes its update in place or the preparation fails with that cause"
  (choices.md, picks of step 8, pick 6).
- The first failure of a build puts the change back, also one that a second try could pass (step 9b).
- The words `replace` and `begin_again` stay refused in an AoN request (step 9).
- `Management::apply_operations`, which only the isolation host calls, stays until stage 9 (choices.md).
- By main, on what the draft left open (in `choices.md` of the main tree, not in your copy): a program learns
  from the answer `PutBack` and from the docs that its object is gone, and no field is added; a request with
  the ID of a request that was put back gets the earlier answer and its object is dropped, so the docs say
  "send a new request"; when every handle is dropped with no shutdown the object goes with the driver, and
  that is right as it is (prove the one drop with a test); the models are enough for this step.

## Not in this step
An object in an instance that keeps its configuration (step 14). Isolation groups (stage 9). A change of a
model, a property or a rule. A test below the public API of an open change that needs a new object for
`email`: no request gets there.

## Tests
In `lib/tests/management/`, through the public API, in an instance that keeps nothing, unless a line says
"crate". Each test of an object ends with `Report::calls()` and exactly one "drop".
- `u6_an_added_object_waits_for_its_change`: `email` is Pending with `ItsChange` and is initialized and not
  started; then it runs. Rule 57, `aNewNodeWaitsForItsChange`.
- `u6_an_object_whose_initialize_fails_puts_the_change_back`: `Failed` names `email`; the node is gone. Rule
  55, `aFailureWithTheNewSettingsPutsTheChangeBack`.
- `u6_an_object_whose_start_fails_puts_the_change_back`: the same after the apply has begun. Rule 55. Not
  confirmed: whether `dispose` keeps or erases here.
- `u6_the_time_limit_puts_an_object_back`: the hook `initialize` is held. Rule 52,
  `everyOpenChangeHasATimeLimit`.
- `u6_a_withdrawal_puts_an_object_back`: once while a part is absent (only "drop"), once when it is
  initialized ("dispose", "drop"). Rule 52, `aWithdrawalPutsTheChangeBack`.
- `u6_a_new_object_is_taken_after_a_put_back`: the same name, a new object, a new request: it runs. Rule 45.
- `u6_a_removal_of_an_object_is_last`: `email` works until the change is applied. Rule 34, `removalsAreLast`.
- `u6_a_removal_that_is_put_back_keeps_the_object`: a full definition without `email` and with an `audit`
  that fails: `email` never stopped, was initialized once, and gets the next row. Rules 34 and 45,
  `putBackRestoresTheConfiguration`.
- `u6_an_object_goes_on_beside_a_change_of_others`: new settings for `big-orders`, applied once and put back
  once; `email` keeps its object. Rule 45, `aSuppliedObjectIsNotBuiltAgain`.
- `u6_a_shutdown_lets_a_staged_object_go`: `shutdownLeavesNothingStaged`.
  `u6_a_preview_with_an_object_opens_nothing`: rule 12, only "drop".
- `u8_no_snapshot_while_a_removed_object_is_there`: snapshot and export during an open removal of `email`,
  and after its end. `noSnapshotWithASuppliedObject`.
- `u6_a_host_change_is_applied_whole` and `u6_a_host_change_is_put_back`, in `host_components.rs`: rule 18,
  `anAppliedChangeIsWhole`, `putBackRestoresTheConfiguration`.
- `u7_a_keeping_instance_refuses_an_object_in_either_mode`: also with the word (pick 5).
- `u5_a_word_is_refused_where_no_definition_is_sent`: only what stays refused, with its text.
- Crate, `u6_an_object_is_let_go_when_the_store_refuses`: `Kept` refuses the acceptance once and the put-back
  once; one drop in each case.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-11b-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-11b/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u7_/) | test(/supplied/)' --stress-count 20`.

## Report (final message, at most 30 lines)

First: the call site of a program that adds `email` as an object with the all-or-nothing word, and what it reads after a put-back. Then what you built for each task, in one line each, and for task 3 the drop count that each test shows. Every refusal that stays, with its text. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
