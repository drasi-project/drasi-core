# Stage 7, step 16a, part 3: the engine names the components without a plan

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wm/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s7-16a3`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in the engine: `ctl/reconcile/`, `ctl/event_loop.rs`, `ctl/handle_requests.rs`,
  `ctl/dependencies.rs`, `ctl/open_change.rs`, `ctl/component_log.rs`, `lib/src/graph/runtime.rs`,
  `lib/src/graph/engine.rs`, `lib/src/graph/instance.rs`, `lib/src/lib_core.rs`. Change nothing there.
- One engineer works in `lib/src/management/`, `lib/src/lib_core/api.rs` and `lib/src/status.rs`, and one
  writes test files `lib/tests/management/unit_replay*`. Change nothing there.
- A finished step that is not in your tree changed `ctl/completion.rs`, `ctl/switch.rs`,
  `ctl/observations.rs` and `lib/src/graph/component/lifecycle/model.rs`. Change nothing there.
- Your files: `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/deploy.rs` (task 6 only),
  `lib/src/graph/component_stores.rs`, `ctl/tests/logged.rs`, and the sentences of `lib/AGENTS.md` that
  task 9 names. If a task cannot be done without another file, tell `main` first.
  (`ctl/` is `lib/src/graph/engine/controller/`.)
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


Short: `ctl/` = `lib/src/graph/engine/controller/`; `gr/` = `graph-runner/src/`. A *plan* is the
`ComponentPlan` that the runner needs of a component: its ports, its way to start, its sizes.

## What this step is
The example: a logged graph `orders` -> `big-orders` -> `email` with the store `disk`. A first process ran:
the log has data of all three. A new process begins, and the plugin of `big-orders` is not installed.

**Today.** The engine begins on a log with data (part 1), but not while one component has no plan: it makes no
runner, closes the log, and all three wait. Since part 2 the runner can keep `big-orders` as a **place
holder** made from its stored rows. The engine does not yet: `whole_graph` gives an empty `without_a_plan`.

**The design.** `lib/spec/rules/computation-graph.md`, P4, P10, L4 and LG2 to LG5. Read them first. In
`lib/spec/graph_flow_logged.qnt`:
- `crash`: every node is Pending without an object, and its data stays.
- `follow`: a new object of a component that the graph `keeps` changes nothing in the flow
  (`aNewObjectGoesOn`). Only the state `NotInGraph` gives the event "erased" (`objectEvent`).
- `begin` with `waitsForAnObject` (G10): only a reader without a place waits for the object of its sender.
  `email` has its place on `disk`, so it reads on.
- This model has no plugin. In `lib/spec/dependency_wait.qnt` a component without its plugin is Pending
  (`cannotBeBuiltIsPending`).

**This step** ends the interim rule. The runner gets `orders` and `email` with their plans and `big-orders` in
`without_a_plan`. `orders` and `email` run with their data, `email` reads what the buffer of `big-orders`
still has, and `big-orders` is Pending with its cause until its plan is there. **The next step (16b)** makes
the waits, the switch, the removals and the changes of ports and inputs whole.

## What is there
**The desired graph** (`ctl/data_flow.rs`).
- `desired_flow` gives `DesiredFlow { wanted, inputs, left_out }`. `LeftOut` has only `name` and `why`.
  `inputs` lacks each connection with a component that is left out, and the edges of bootstrap providers.
- `Places::follow` treats a member that is not in `wanted` as one that left: `Runner::leaves`, then
  `Runner::remove`. For a member whose ports differ it disconnects and calls `remove`. **On a place holder
  `leaves` and `remove` both erase the data.**
- A `Member` with `is_taken: false` is one that the runner refused; `Link::graph_side` gives its `problem`.

**The start with the log** (`ctl/data_flow/logged.rs`). `makes_the_logged_runner` first gives the graph to a
trial runner without a log (`Places::follow`). `refused` lists what that one refused: components, and also
connections. With data, any entry in `left_out` or `refused` gives `NotBegun { can_pass: false }`. `log_opens`
opens nothing when `wanted` is empty.

**Why a component has no plan, its state once a runner is there, and what brings the plan:**
- Its type is not registered (`desired_flow`). Pending, `DependencyWait::ComponentType` (`absent_for`). Only a
  later process brings the plan.
- It waits for an open all-or-nothing change (P11; `desired_flow`). Pending, `ItsChange`. The apply brings the
  plan: it calls `follow_graph`.
- Its ports cannot be read (an `Err` in `wanted`). Pending with a `Need` if a setting has no value
  (`unmet_needs`); else CreationFailed with the reason. A new definition or a later process brings it.
- The trial runner refuses its plan (`Runner::add`; in `refused`). CreationFailed with that reason. A new
  definition, or its bootstrap provider, brings it.
- The graph has no settings of it (`desired_flow`). No way for a host to reach this was found.

No reason: an absent resource or a need that is not met. `desired_flow` asks for neither, so such a component
has a plan and waits with it. A supplied object has a type only while its process lives
(`src/application/supplied.rs`); a logged graph refuses such objects from 16c on.

**In one process** no other type comes (`Driver::effective_types`), so a missing plugin comes only with a new
process, and there `Runner::logged` gets the plan at the start. A component that waits for its change is new,
so it comes with `Runner::add`. `gets_its_plan` is left for a new definition that repairs the ports or the
plan. That change loses the data where the ports or the flow differ (`plan_by_loss`, `ports_change`).

**The five words of `WithoutAPlan`** are in the node: `descriptor.id()`, `name`, `role.into()`, and
`descriptor.flow()` for the start and the window (see `component_stores::plan`). The switch is on (part 1).

**The runner** (`gr/runner.rs`, `gr/beginning.rs`, `gr/world/without_a_plan.rs`), read in the code:
- `WholeGraph { components, without_a_plan, inputs, open_erases }`. `inputs` is every connection, also with a
  component without a plan at an end. One in the list that the log lacks is not in the graph
  (`UnknownComponent`), and comes with `add`.
- `gets_its_plan(plan)`. The same OUT and notice ports and the same role: it goes on. Otherwise it and its
  readers that have run begin again in this one call, and a reader that is not at rest is `ReaderHasRun`.
  Another way to start or window is `OtherDefinition`. A connection without its port is `NoSuchPort`. It can
  answer `WaitsForTheStore`. A refusal has written nothing.
- `inputs_not_connected()`; `connect` takes an input from that list, and so does `remove` of an end.

**What the runner answers to the engine for a place holder:**
- `graph_side`, `built`, `built_with`, `runs`, `settings_changed`: `HasNoPlan`. The engine must not come here.
- `prepares`: `HasNoPlan`. `new_place` needs an object, so it does not come; `checks_place` may ("Decided").
- `command`: `HasNoPlan`. `has_again` must not call it. `set_flow` (`FlowView::command`) of a place holder
  still answers with an internal error: that is for step 16b, and you leave it.
- `connect`: `HasNoPlan` with it as the reader, or for an OUT port that it lacks. That is a wait, no failure.
- `renamed`, `names_provider`, `flow_of`, `ports_of`: they work. Call them as for any member.
- `leaves`, `remove`: erase it; `HasAReader` while it is read. Only when the definition lacks it.
- `disconnect`: `ReaderHasRun` for a reader with data. Keep the input, as today.

**The connections.** `check_connection` (`ctl/deploy.rs`) says Ok when the reader has a place and the type of
the sender is not registered. For every other reason it asks `DataFlow::connected`, which refuses an input in
`Places::unconnected`; then the reader is Blocked with a terminal failure (`record_refused_connection`).

**The tests of part 1** (`ctl/tests/logged.rs`). A second `shop.starts()` of a `Shop` is a new process with
the same IDs. The closure `without_the_type` in the `lg2_...` test makes a builder without `Counted`.

## Tasks
1. **The desired graph says all that it knows of a component without a plan**: the five words of
   `WithoutAPlan`, and every connection of the definition, also those with such a component at an end. The way
   from the flow settings to `Start` and the window is in one place, for a plan and for `WithoutAPlan`. A
   memory graph gets from it exactly what it gets today. Files: `ctl/data_flow.rs` (`desired_flow`,
   `DesiredFlow`, `LeftOut`, `follow_graph`), `lib/src/graph/component_stores.rs`.
2. **The runner begins with the whole definition.** Each component is once in `components` or once in
   `without_a_plan`, for every reason above, also for one that the trial runner refuses. `inputs` has the
   connections between components with a plan that the trial took, and each connection with a component
   without a plan. The interim rule goes, with its text and what loses its last user (look at `can_pass`). A
   new definition stays a reason to try a log at once that did not begin. A connection
   between two components with a plan that the trial refuses: its reader goes into `without_a_plan`, and so
   does a component that the trial refuses because its bootstrap provider has no plan ("Decided for you").
   File: `ctl/data_flow/logged.rs`.
3. **After the start the engine knows its place holders.** A component of the list that the runner has
   (`flow_of` answers) is a member of `Places` that is marked as a place holder: it has a mailbox, also in the
   map that the postman reads, and it keeps the reason why it has no plan, so its build can say it. One that
   the runner does not have is no such member, and comes with `add`. `Places::inputs` has the inputs that the
   runner has: those that were given, without `inputs_not_connected`. Files: `ctl/data_flow/logged.rs`,
   `ctl/data_flow.rs` (`Member`).
4. **No follow erases a place holder that the definition has.** `Places::follow` makes for it only the calls
   that the list above allows:
   - It has no plan still: its name follows the definition, and so does the bootstrap provider that it names
     (else `remove` of a provider that left is refused). Its inputs stay.
   - The definition lacks it: it leaves as any member does (`leaves`, then `remove`), and that erases it
     (LG3). While `email` keeps data of it, `remove` answers `HasAReader`, and it is asked again, as today.
   - Its reader or its sender leaves: as for a component at rest that has data. `email` goes, and `big-orders`
     keeps its data. `orders` goes, and the input stays in the runner because `disconnect` is refused.
   - An input that waits for a plan is a wait and never a failure of `email` or of `big-orders`.
   - File: `ctl/data_flow.rs` (`Places::follow`, `unnames_providers`, `has_again`, `DataFlow::renamed`).
5. **The plan does not come in the same process yet.** A place holder stays one until the process ends,
   also when a new definition repairs what was wrong: `Places::follow` never calls `gets_its_plan` in this
   step (16b does, with the cases of other ports, of another way to start and of a store that has no room).
   Its build is not tried while it is a place holder, and its cause then says, in plain words, that its
   data is kept and that it goes on at the next start of the process. Say in the report which
   `DependencyWait` and which `Problem` a host reads for that, and use ones that are there.
6. **`orders` and `email` do not wait for `big-orders`** (P4), and only `big-orders` has a cause: its plugin.
   The present code gives this once there is a runner. Change `ctl/deploy.rs` (`check_connection`) where a
   stored connection of a place holder is refused there. And make one rule of two: today the reader of a
   sender whose ports cannot be read is Blocked with a terminal failure (`record_refused_connection`), and
   the reader of a sender whose type is not registered is not. A sender without a plan, for any reason, is no
   failure of its reader (P4), in a memory graph too. If that needs more than a small change of
   `check_connection` and `DataFlow::connected`, leave it and say so in the report.
7. **An all-or-nothing change is not blocked by the log** (open point 3 of part 1). Today, when `audit` is
   added while the graph waits, `audit` has no plan, so the log does not begin; its new object waits for the
   log, so the change is put back at its limit. After task 2 the runner begins without `audit`, and the apply
   brings it with `add`. Tasks 1 to 3 should be enough.
8. **A graph in which no component has a plan opens its log** (open point 4 of part 1). Today `log_opens` asks
   if `wanted` is empty, so the log stays closed and every cause also says "the log of the graph is not open
   yet". After this step only a graph without components opens no log. Each component then names its own
   plugin and nothing else, and nothing is erased. File: `ctl/data_flow/logged.rs`.
9. **The words.** The head of `ctl/data_flow/logged.rs`; the comments of `LeftOut` and `follow_graph`; in
   `lib/AGENTS.md` "It is never begun from a part of the graph" and "a log that has data is not begun on".

## Decided for you
- `choices.md`, "The runner keeps a component that has no plan at the start": a place holder "is a component
  of the plan that is at rest and has no object", and when the plan comes "the result is the same as if the
  plan had been there at the start". Use this rule where a case is not named here.
- The same entry: a plan with another start or window "is refused, and the data stays"; an input that the log
  lacks is connected "when the plan has come"; other OUT ports begin again (G6).
- `choices.md`, "The place holder of the runner": the first write changes the switch and its time in the state
  row of `big-orders`, and no other row of it. So no test compares that row.
- In an all-or-nothing change another plan in a logged graph is "a build that failed, so the change is put
  back" (`choices.md`, stage 6, step 8, pick 7). So `checks_place` stays as it is.
- The memory graph does not change: a component without a plan is not in its runner, and comes with `add`.
  The one exception is the rule of task 6.
- One rule for the start on a log with data: nothing but the component itself waits for a component whose
  plan cannot be taken, and it keeps its data. So a component that the trial runner refuses is in
  `without_a_plan`, whatever the reason: its own plan, a connection of it as the reader, or a bootstrap
  provider of it that has no plan. Nothing is erased for such a reason: only a removal from the definition
  erases (LG3), and a change that a host sends and that loses the data (G6).
- A reader whose bootstrap provider has no plan goes into the list too, also when it has loaded. That it
  could go on (K2) is for 16b. Its cause names the provider.
- A component whose type refuses the stored settings is CreationFailed with the reason, as the code has it
  today, and one with a setting without a value is Pending with its `Need`. Both keep their data.
- `kind: logged` stays refused for a host, so all tests are in `ctl/tests/logged.rs`.

## Not in this step
- 16b: a plan that comes in the same process (`gets_its_plan`, and what a host sees when the runner refuses
  it); `set_flow` of a place holder; a reader that has loaded and goes on beside a bootstrap provider
  without a plan; a start that `Runner::logged` itself refuses for a reason that the trial cannot see (it
  stays `NotBegun` with the text of the runner, as today).
- 16b: the switch after a restart; an erase that a crash cut (`open_erases` stays empty); a wait of `leaves`,
  `remove` or `disconnect` for room; other ports or inputs of a component that has data, also of a place
  holder; a component that had a plan in this process and loses it.
- `graph-runner/`, `graph-flow/`, any model or rule.
- `ctl/reconcile/`, `ctl/{completion,switch,observations,event_loop,handle_requests,dependencies}.rs`,
  `ctl/{open_change,component_log}.rs`, `lib/src/graph/{runtime,engine,instance}.rs`,
  `lib/src/graph/component/lifecycle/model.rs`, `lib/src/lib_core.rs`, `lib/src/lib_core/api.rs`,
  `lib/src/status.rs`, `lib/src/management/`: others have them. If you need one, tell `main`.

## Tests
On `Shop::new("kind: test.continuous-model/counted")`. "Without the plugin": as `without_the_type` builds.
- `lg2_a_component_without_a_plan_keeps_its_data`: replaces
  `lg2_a_graph_with_a_component_without_a_plan_waits_and_erases_nothing` (a line in `deleted-tests.tsv`).
  Second process without the plugin: `orders` and `email` run, the one cause is `Problem::PluginMissing` of
  `big-orders`, its own rows (`all_rows`) and count (`indexed`) are as before, and `orders` sends one more.
  Third process with it: `email` gets that order once (LG2, P10, `aNewObjectGoesOn`).
- `p4_a_reader_goes_on_beside_a_sender_without_a_plan`: `email` was stopped while one more order went through
  `big-orders`. Without the plugin it reads that from the buffer, once, in the same epoch (P4, LG4).
- `p10_a_component_without_a_plan_is_kept_over_two_processes`: two processes without the plugin, then one with
  it: the count, the numbers and the epoch go on (P10).
- `lg3_a_component_without_a_plan_that_is_removed_is_erased`: `remove_component("big-orders")` without the
  plugin. The log has nothing of it, and all of `orders` (LG3, "erased"). From the end of the replaced test.
- `lg5_a_component_that_the_log_lacks_comes_with_its_plan`: a fresh log without the plugin, then a process
  with it. `big-orders` runs, and nothing has failed (LG5).
- `u57_a_change_is_applied_while_a_component_has_no_plan`: without the plugin, `audit`, which reads `orders`,
  is added all-or-nothing. It runs, and `big-orders` keeps its data (unit rule 57, P11).
- `lg2_a_graph_without_any_plan_erases_nothing`: a builder with none of the types. Each component is Pending
  for its own plugin only, and the rows stay. The next process has all types and goes on (task 8).
- `lg2_a_reader_whose_connection_is_refused_keeps_its_data`: the second process has another type of the
  kind of `big-orders`, which lacks the OUT port that `email` reads (make it in the test module). `email` is
  not built, its cause names the connection, its rows and those of `big-orders` are as before, and `orders`
  and `big-orders` run. The third process has the first type again: `email` goes on (LG2, P7, P10).
- `lg2_a_reader_of_a_provider_without_a_plan_keeps_its_data`: `big-orders` loads from the provider `history`.
  The second process lacks the plugin of `history`: `big-orders` is not built, its cause names `history`,
  and its rows are as before. The third process has it: `big-orders` goes on and loads nothing again (K2).
- `lg2_a_place_holder_stays_one_until_the_next_process`: the second process has a type whose `ports` refuse
  the stored settings; a new definition repairs the settings; `big-orders` is still not built, its cause
  says that it goes on at the next start, and its rows are as before. The third process: it goes on (task 5).
- `p4_a_sender_whose_ports_cannot_be_read_fails_no_reader`: in a memory graph (task 6), if you built it.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-16a3-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-16a3/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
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
  `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The tests of the logged graph 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/logged/)' --stress-count 20`.

## Report (final message, at most 30 lines)

First: for each reason for which a component has no plan, the state and the cause that a host reads, and what the log has of it after the start. Then what changed for a memory graph (expected: only the rule of task 6). Then each function of `ctl/data_flow.rs` that you changed, by name. Then what you left for step 16b. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 200 minutes.
