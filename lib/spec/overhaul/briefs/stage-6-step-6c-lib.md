# Stage 6, step 6c, the half in `lib/`: a new object is built beside also when ports or inputs change

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vr/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-6cl`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Your tree has step 13 of this stage (the words `replace` and `begin_again` of a request, in
  `lib/src/management/` and `components/contracts/`): its engineer has ended, and task 9 changes there what
  it needs.
- One engineer (`g10d`) changes one arm of `Wired::disposed` in `ctl/data_flow.rs` (for `Leaves::ItsData`)
  and adds one test to each of `lib/tests/management/flow_at_a_component.rs` and `component_log.rs`. Leave
  that arm and those two files as they are.
- Engineers of stage 7 work in `graph-runner/`, `graph-flow/` and `components/scripted/`. You change nothing
  there.
- One engineer (`r82`) writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`, `gr/` is
`graph-runner/src/`. G6, B7 and so on are rules of `lib/spec/rules/computation-graph.md`; "rule n" is a rule
of `lib/spec/rules/drasilib-as-a-unit.md`.

## What this step is

Example: `orders` -> `big-orders` -> `email`, a memory graph. A change of the definition gives `big-orders`
a second input, `returns`. Or it gives it another OUT port, transform, buffer size or way to start.
**Today** DrasiLib stops and disposes `big-orders` first and builds the new object after. During the build
nothing runs, and when the build fails `big-orders` has no object at all. And `email` gets a new object too,
only because its sender got another transform.
**The design.** Rule 43: "The graph uses the staged object for every update that needs a new object." Rule
50: when the build fails, the old object goes on. So the new object of `big-orders` is built BESIDE the old
one, the old one works until the new one is ready, and the switch is one operation: stop, exchange, start
(H2 in the header of `lib/spec/unit_change.qnt`).
- G6: a new object that lost its data begins again: it starts by its way of starting, its output begins
  again with a new epoch, and each of its readers restarts completely (B6, B7, A6).
- P4: what a producer does changes nothing in the state of its readers. `email` keeps its object.
- UF1 (`lib/spec/unit_flow.qnt`): a staged object takes no part in the flow.
- No model has a change of ports or connections at a switch (the header of `unit_flow.qnt`, "Abstracted
  away"). The rules in words above say what must be true, and your tests hold the code to them.
**The runner half is done and in your copy.** `Runner::prepares(plan, inputs) -> Result<Prepared, RunnerError>` checks a new plan and new inputs beside the running
object and gives the graph side for the staged build. `Runner::built_with(&prepared, object) -> Result<Exchanged, NotBuilt>` exchanges object, plan and inputs in one
step. `Exchanged` has the new `object`, the number of the old one (`old_object`; the controller holds that object already), `old_plan` and `old_inputs`. `Prepared` holds the plan, the inputs and the index. It reserves nothing, and it goes stale only when the component is removed and added again (`PreparedForAnother`). `built_with` borrows it, so the same plan and object can be tried again after a refusal.
**This step** makes DrasiLib use the two calls. The step after it (8) keeps a replaced object during an
open change and puts it back.

## What is there

- `lib/src/graph/engine/update_plan.rs`: `ports_change` is true for other ports and other flow settings of
  the component itself (way to start, buffers, transforms, reorder window). `plan_by_loss` then answers a
  loss of data. A plan of an update has one form: `management::UpdatePlan` with `contract::Loss`.
- `rec/preview.rs`: `begins_again` holds the components with other inputs or other ports. They are in
  `replace` and are kept out of `beside`. `other_set` is also true for each READER of a component in
  `other_ports`: so today `email` gets a new object when `big-orders` gets another transform.
  `is_built_beside` asks: has it an object, the same role, is its component type there, has the data flow it.
  A component whose active object loses a resource, or whose staged object loses one, goes into `replace`.
- `rec/execute.rs` disposes what is in `replace` before the commit. `rec/commit.rs`, `commit_desired`, calls
  `switch_to` for `beside`, then `follow_graph` at once: before the staged build and before the switch.
- `ctl/data_flow.rs`, `DataFlow::follow`: a member with other ports or another flow is removed from the
  runner and added again, with a new plan, store and mailbox. A refusal stays in `Member::problem` until the
  next change. A sender that left the desired graph stays as `has_left` while a reader finishes what it sent.
- `ctl/staged.rs`, `launch_stage`, takes the graph side of the present plan. `ctl/switch.rs`,
  `advance_build` and `advance_exchange`, drive the switch; the staged object is built only when
  `dependencies::absent_for_build` is empty, and a host reads the wait as `Problem::UpdateWaits`.
  `ctl/launch.rs`, `take_place`, closes the store, opens it, and calls `Wired::built`: one store, one plan.
- `lib/src/graph/component_stores.rs`, `plan`, makes a new `ComponentStore` with each plan. So the new plan
  has another store object than the old one.

## Tasks

1. **The preview.** A component with an object whose ports, flow settings or set of inputs change is in
   `beside`. Its update loses the data (G6), also when the preview makes the update itself. The path without
   a staged object stays for: a resource of the old object that leaves or is replaced under its name (P6), no
   object, a missing component type, another role.
2. **The readers keep their object.** `email` is not replaced because `big-orders` got other ports, another
   transform or other inputs. It restarts completely by the runner (B7), with no call of the controller.
3. **The data flow follows later.** For a component that will switch, `follow_graph` leaves the member, its
   store and its connections as they are, and keeps the new plan, inputs, ports and store as "waiting". The
   old object runs on with its old inputs. A newer definition takes the place of what waits. A definition
   that is again the one of the running object leaves nothing waiting.
4. **The staged build** uses the graph side of the prepared plan. A refusal of the preparation is a failed
   build: rule 50, `Problem::UpdateNotBuilt`, and the old object runs. What was prepared and went stale is
   prepared again, not reported.
5. **The exchange** closes the old store with a loss of data, opens the store of the new plan, and makes the
   exchange of the runner. The two stores are never open together (rule 40). Then the member has the new
   ports, flow, store and connections. A failure after the stop is one of the new object (rule 41). A second
   try of the exchange after such a failure gives the same result as a first one.
6. **After the exchange** the connections that only waited for it are made, for example `audit` on a new OUT
   port of `big-orders`, and `Bound` is published. No reader waits for the next change of a host.
7. **A sender that the same change removes** (`orders` goes, `returns` comes): `orders` leaves at once, as
   today, and `big-orders` runs on without it until the switch. The flow forgets `orders` after the exchange.
8. **The words that go**: what only the older path used. Search `replace`, `begins_again`, `other_ports`,
   `rebind`. Correct `enum Rule` in `lib/src/test_support/reconciliation/checks.rs`
   (`ReplacedIsBuiltBeforeItStops`, `NotBuiltBesideRetiresFirst`) and, in `lib/AGENTS.md`, the bullets on
   reconciliation, the switch and `follow_graph`: they say what is true now.
9. **A word of a request reaches a component that failed for good** (last, and small). `big-orders` is Failed
   because its object refused `setting: 2`, or its creation failed for good. A request then says
   `.replace("big-orders")` or `.begin_again("big-orders")` and changes nothing else. Today
   `rec/preview.rs` refuses such a plan ("terminal creation failure requires a changed specification"): it
   lets only a retry request through. So the engineer of step 13 made the management side send no plan for
   it, and the request is accepted and changes nothing. A word of a host is a request, as a retry is
   (`requestCreateAgain` and `requestReplace` of `component_state.qnt`; `needsNew` of `unit_change.qnt`: a
   Failed object takes no update on itself). After the task the controller builds the new object for a word,
   the management side sends the plan again (`loss_by_word` in
   `lib/src/management/runtime/update_planning.rs` leaves it out, and its comment says why), and two tests of `lib/tests/management/drasilib_unit.rs` pass without
   their `#[ignore]`: `u4_replace_is_the_way_out_of_a_refused_update` and
   `b6_begin_again_reaches_the_data_after_a_failed_creation`. Without a word and without a retry the
   refusal stays as it is. If this needs more than the condition in `preview.rs` and the plan in
   `loss_by_word`, stop the task there, leave the two tests ignored with the cause, and report.

## Decided for you

- **One path for every new object that can be built beside** (rule 43; `choices.md`: "One path for a new
  object that cannot be built beside"). "A component whose set of inputs changes gets a new object and
  begins again" (`choices.md`): nothing cheaper, also when only one of three inputs changes.
- **A reader of an OUT port that goes** with the new plan has a connection that does not fit. P7: "The
  subscriber is Blocked, and its producer is not held back." T2: it can be built and cannot start. So it
  keeps its object, finishes its work and is stopped BEFORE the exchange of its sender, as the reader of a
  sender that leaves is (P5). The runner ends the connection of a reader at rest inside the exchange, and it
  refuses the exchange (`ReaderHasAnObject`) while such a reader still works. Use the path that is there for
  a connection that does not fit; add none.
- **What a host sees during the build:** a connection is made when the flow has it. So `returns` ->
  `big-orders` is "not made yet" until the exchange, as every connection that the flow does not have.
- **A removal is never held back by the build of another component.**
- **The old plan and inputs** come back from the exchange with the old object. Keep them beside the old
  object for as long as it lives (`OldObject` in `ctl/switch.rs`): step 8 puts an old object back with one
  more exchange. Today they go when the old object is disposed.
- **An update that waits** for an absent resource or an unmet need (`Problem::UpdateWaits`) waits in the same
  way when the ports or inputs change: the old object runs on, and the new one is built when the need is
  met. A change that adds a declared need is a change of ports, so it now waits too.
- Only a component that leaves gets `dispose` with `Data::Erase`; the old object of a switch gets
  `Data::Keep`. An accepted update is complete when the exchange is done. (Both `choices.md`.)
- **A count that changes in a test you keep:** where a test counted a new object of a READER because its
  sender got other ports or another transform, the reader now has one object and loads twice. Change only
  that count, say so in the report, and keep the assertion that it loaded again.
- **From the engineer of the runner half:**
  - The call site, as that engineer wrote it: `let prepared = runner.prepares(plan, inputs)?;` (the old object works on), then the build of the new object with `prepared.graph_side()`, then `let exchanged = runner.built_with(&prepared, object)?;` after the pauses or stops and the end of the work (`WorkEnded`).
  - `prepares` refuses: no object (`NotBuilt`), another role, all that `add` refuses in a plan, all that `connect` refuses for an input (but not that its reader has run), `NotItsInput`, `Inputs`, and `NotInALoggedGraph`. `built_with` refuses all of that again, and `Works`, an object of another role, `PreparedForAnother`, `State`, and `ReaderHasRun(input)`.
  - Before the exchange the graph side of `Prepared` answers only `index()`.
  - Before the exchange, stop each reader of a port that goes, until it is at rest. An input that is not connected does not by itself refuse a start: the controller keeps such a reader Blocked (P7, T2).
  - If the state store of a reader of a port that goes cannot be emptied, the exchange still happens, and that reader gets `Torn` at its next start. The runner has no test for it: write one through the API if a scripted store can do it, and report what you see.
  - A port that stays is matched by its name. The hidden sender of notices is always made anew.
  - To go back (step 8, not yours): `prepares(old_plan, old_inputs)`, then `built_with` with the old object; it begins again too, and `old_plan` must keep the same index store.

## Not in this step

An open change, a kept object and a put-back (steps 8, 9). A logged graph: the runner refuses both calls
there, and the path without a staged object stays for it. A resource that leaves or is replaced under its
name. Any change in `graph-runner/` or `graph-flow/`: if a call does not do what the runner's text says,
tell `main` with the smallest case, and do not repair it there. Any change of a model or a rule.

## Tests

`lib/tests/management/active_and_staged.rs`:
- `u6_a_change_of_the_inputs_is_built_beside` takes the place of
  `u6_a_change_of_the_inputs_disposes_first_and_builds_again`: records pass while the build waits (rule 43).
  The old test goes with its line in `lib/spec/overhaul/deleted-tests.tsv` (reason: the rule it showed is
  replaced by rule 43 for this case).
- `u6_other_ports_are_built_beside`; also for a transform, a buffer size and the way to start (rule 43).
- `u6_a_build_with_other_inputs_that_fails_leaves_the_old_object_running`: the old inputs still flow (rule
  50, `oldObjectStaysWhenNewCannotBeBuilt` of `drasilib_unit.qnt`).
- `u6_a_plan_that_the_flow_refuses_stops_nothing` (rule 50).
- `u6_an_object_that_needs_an_index_for_the_first_time_is_built_beside` (rules 36, 40).
- `u6_the_stores_of_two_plans_are_never_open_together` (rule 40).
- `u6_b7_a_reader_keeps_its_object_when_its_sender_gets_another_transform`: one object, and it loads twice.
- `u6_a_newer_definition_with_the_first_inputs_leaves_the_old_object_running` (rule 43).
- `u6_k2_a_new_reader_of_a_new_port_runs_after_the_switch` (K2, T2).
- `u6_p7_a_reader_of_a_port_that_goes_is_blocked_and_does_not_hold_its_sender_back`: it keeps its object,
  the switch of its sender is done, and a finding names the port (P7, T2).
- `u6_p7_b7_the_port_is_back_and_its_reader_loads_again`: with the same object of the reader (P7, B7).
- `u6_a_sender_that_the_same_change_removes_leaves_at_once`: the old object runs on with its other input.
- `u6_g10_a_new_input_without_an_object_is_waited_for_after_the_switch` (G10).
- `u6_other_inputs_wait_for_a_resource_that_is_absent`: `Problem::UpdateWaits`, and the old object works.
- `u6_p6_a_resource_that_is_replaced_disposes_first`: the path that stays.
Keep `k2_*`, `b6_k2_*`, `c2_g6_*`, `g6_k2_*` of `running_changes.rs` and
`g6_other_transforms_make_the_component_begin_again` of `port_transforms.rs`.
For task 9, in `lib/tests/management/drasilib_unit.rs`: the two tests that lose their `#[ignore]`, and
`u4_a_word_during_an_update_that_the_object_then_refuses_gets_a_new_object`: `.replace("big-orders")`
arrives while `big-orders` takes `setting: 2` in place, and the object then refuses the setting; the word
is not lost, and `big-orders` gets a new object (rule 17, `needsNew`).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-6cl-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-6cl/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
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
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u6_/)' --stress-count 20`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. Where the plan, the inputs and the store that wait are kept, and where the old plan and inputs are kept with the old object. Each test whose count of a reader's objects changed, with the old and the new number. What a host reads during the build of a new object with other inputs (the state, the connection, the problem). What step 8 must know to put an old object back. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
