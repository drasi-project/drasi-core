# Stage 7, step 16b, part 2: the switch is as the user left it

STEP 7-16b-2: `set_flow` works in every state of a component, and after a restart or a crash each switch is as the user
left it, in a memory graph and in a logged graph.

**Replaced on 2027-01-01 by `../stage-7-step-16b-2.md`.**

DRAFT of 2026-12-31. The order of the six parts and the map of the plan's points are in
`drafts/stage-7-step-16b-1.md`. This part comes after part 1, because a command that has no room is made later in the
way of part 1. The code was read while another engineer changed it: look for each name again. "Read" means read in the
code, and nothing was run. Short: `ctl/` is `lib/src/graph/engine/controller/`, `gr/` is `graph-runner/src/`, `mgmt/` is
`lib/src/management/`.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules F1, F2, G3, A13, A14 and LG5 in `lib/spec/rules/computation-graph.md`; the unit rules 6, 24, 26 and 47 to 49.
- `command` and `crash` in `lib/spec/graph_flow_logged.qnt`: `on` is the switch as the user set it. A command sets it in
  every state but `NotInGraph`, and only for a component that is Running it goes on the line. A crash leaves `on`.
- `choices.md`: "A logged graph with data", pick 1; "The three answers that stage 7, step 16 needs", answer 2.
- `ConfigurationSession` in `mgmt/store.rs`, `StoredConfiguration` in `mgmt/journal.rs`, `KeepingSession` in
  `mgmt/keeping.rs`, `Reads::serve` in `mgmt/runtime/serve.rs`, `DrasiLib::set_flow` in `lib/src/lib_core/api.rs`.

## The case

`orders` -> `big-orders` -> `email`. The user turns the switch of `big-orders` off, because a report must not change for
an hour. In that hour the process restarts.

**Today** (read). `set_flow` makes one call, `FlowView::command`, and stores nothing. Its doc says "a new instance on the
same store has every switch on", and that is so in both kinds of graph: `component_stores::plan` leaves the switch of the
plan as it is, on, `component_stores::without_a_plan` sets it on, and the start of a logged graph gives
`whole_graph(.., |_| true)`. The one call of `set_flow` can also fail for no good reason:
- `WaitsForTheStore` (the line is full), `HasNoPlan` (a place holder) and `HasLeft` become `DrasiError::Internal`;
- a component that the runner does not have, because its plugin is missing or `disk` is not there, gets
  `DrasiError::InvalidState`.

**The rule.** "A command sets the switch of a component in any state" (G3). After a restart each switch is as the user
left it, and a drain that was running is over (A13). The configuration store keeps it at once (LG5). It is an operation
and no change: no revision, and no part of the definition (unit rule 6).

## Tasks

1. **The configuration store keeps the switch.** A `ConfigurationSession` gets two calls: one sets the switch of a
   component, and one gives the components whose switch is off. `StoredConfiguration` holds them for the stores that use
   it. They are not in `CommittedConfiguration`, so a snapshot, an export and the journal do not have them.
   - The record of a component goes when its removal is complete: when `complete_updates` marks its erasure
     (`DirectiveAction::Erase`). Not earlier: an all-or-nothing change that removes `email` can be put back.
   - When the keeping ends (`KeepingSession::commit_and_end`), the switches of that moment go along into memory, and a
     later command writes nothing to the disk (unit rules 47 to 49).
   - `Flow::Drain` is stored as off.
   - The stores in the build: `mgmt/memory.rs`, `mgmt/keeping.rs`, `lib/tests/support/kept_store.rs`,
     `lib/tests/management/{managed_identity,component_creation_identity}.rs`, and two in `mgmt/runtime/tests/`
     (`close/shutdown_outcome.rs`, `open_change/kept.rs`). `components/config_stores/redb` is out of the build until
     stage 10 and lacks `end_change` already: leave it.
2. **`set_flow` stores first, then tells the graph.** When the store refuses, `set_flow` gives its error
   (`DrasiError::Store`) and nothing has changed. It returns when the store and the graph have the switch, and does not
   wait until the line has it (answer 2). Two calls for one component at the same time end in one order: the store and
   the graph have the same last word. A change that is being carried out does not hold `set_flow` back: `Reads::serve`
   answers a read beside a turn, and this call changes nothing of the driver either.
3. **The graph keeps the switches, and the runner follows.** The data flow of the engine (`DataFlow`) has the components
   whose switch is off, also while it has no runner. From there:
   - each plan and each `WithoutAPlan` gets its `switched_on`, also at the start of a logged graph (LG5);
   - each follow compares the switch of a member with that of the runner (`Runner::flow_of`) and gives the command that is
     missing. One that cannot be taken now (`WaitsForTheStore`, `HasLeft`) is made at a later follow, in the way of part 1.

   So `set_flow` answers Ok for every component that the graph has, in every state, and `NotFound` for any other name. In
   the end a component is off exactly when the user has it off (`dataFlowsOnlyThroughARunningComponent`).
4. **The runner takes a command for a place holder.** *What the runner lacks: one line.* `World::command`
   (`gr/world.rs`) calls `require_a_plan`, and a command needs no plan: `takes_a_command` uses the flow only. Take the
   check out. The table of the calls in `gr/lib.rs` and the test
   `lg2_a_call_that_needs_the_plan_of_a_place_holder_is_refused` (`graph-runner/tests/runner/begins_from_store.rs`) say
   that `command` is refused: correct both.
5. **What a host reads.** `ComponentInfo::flow` is On for a component that is not in the flow (`info` in `api.rs`: "has no
   switch, and nothing can hold it"). After it: On or Off as the user set it, for each component. `Flow::Drain` stays what
   the runner says.
6. **A component that comes again.** The switch stays as the user set it, as in the models (`theSwitchIsTheUsers`), and the
   store says the same (task 1). `Places::has_again` has a line that puts it on; 8.2-name looks at it. See open point 2.
7. **The words.** The doc of `set_flow` and of `Flow` (`lib/src/status.rs`), and the doc of the store: what must survive.

**Not in this part**: isolation groups; an event of `watch()` for a switch (question 13 of the page); the start and the
stop of a component, which are not stored (unit rule 6).

You may change: `mgmt/{store,journal,memory,keeping,runtime}.rs`, `mgmt/runtime/{handle,driver,serve,basis}.rs`,
`lib/src/lib_core/api.rs`, `lib/src/status.rs` (docs), `lib/src/graph/component_stores.rs`, `ctl/data_flow.rs`,
`ctl/data_flow/logged.rs`, `ctl/{command,graph_control,event_loop}.rs`, the tests named here, `gr/world.rs` and the docs of
`gr/{lib,runner,error}.rs`, `graph-runner/tests/runner/begins_from_store.rs`, `lib/AGENTS.md`, and
`lib/spec/overhaul/deleted-tests.tsv`. Nothing else, and never a model or a rules page. No public name but the two calls
of `ConfigurationSession`.

## Tests

Through the public API, so for a memory graph, with `KeptStore`. In `lib/tests/management/flow_at_a_component.rs`:
- `a13_a_switch_is_as_the_user_left_it_after_a_restart`: off, on again, and off a second time.
- `a13_a_drain_that_was_running_is_over_after_a_restart`: the switch is off, and what was not processed waits.
- `g3_a_switch_is_set_in_every_state`: Pending (its plugin is missing), CreationFailed, Blocked, Stopped, Failed. Each time
  `component()` says Off at once, and the switch is off when the component runs.
- `g3_a_switch_is_set_while_a_change_is_carried_out`: the build of another component is held.
- `lg5_a_switch_that_the_store_does_not_take_changes_nothing`: the error of the store, and data still flows.
- `lg5_two_commands_at_once_end_in_one_order`: four threads; after a restart the switch is as `component()` said before.
- `u6_a_switch_is_in_no_revision_no_snapshot_and_no_export`, and a snapshot that is applied leaves it.
- `u21_a_put_back_leaves_the_switch`: also for a component that the change would remove.

In `lib/tests/management/keeping_ends.rs`: `u47_a_switch_is_in_memory_when_the_keeping_has_ended`: the next instance has the
switch from before the point.

In `ctl/tests/logged.rs`:
- `lg5_a_switch_that_is_off_stays_off`: over a shutdown and over a crash (`Shop::crashes`), with 0 and 2 steps behind.
  `big-orders` takes nothing. `orders` pushes on, and when the switch is on again each order comes once.
- `l2_set_flow_returns_while_the_store_is_behind`: at a closed gate it returns. After the gate opens the runner has it.
- `lg5_a_switch_that_is_set_before_the_log_is_open_counts`: `OpensBadly`, and then the log opens.
- `lg5_the_switch_of_a_place_holder_counts_when_its_plan_is_there`: `set_flow` answers Ok; the next process has it off.

In `graph-runner/tests/runner/begins_from_store.rs`: `lg5_a_place_holder_takes_a_command`: its data stays, and its first
start with a plan has the switch.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-flow` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`--stress-count 20`) | all pass |
| `repeat` | `LIMIT=60 repeat.py`: `lg5_two_commands_at_once_end_in_one_order`, 1,000 runs with 24 at once | 0 failed, none hung |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs (the runs set switches) | 0 failed, or only what failed before your change |
| `doc-tests` | `cargo test --locked --doc -p drasi-lib` | all pass |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a warning
of `timed.py`. Stop after 180 minutes of wall time and report where you are.

## The report

```text
STEP 7-16b-2: done | not done | blocked
The way of a command: <each step from set_flow to the runner, and what is stored where>
The two calls of ConfigurationSession, as a store writes them
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```

## Open points for the primary

1. **API, for the owner's review: two calls more in the contract of a configuration store.** A host that brings a store
   of its own must write them. A: they have no default, so a store that forgets them does not compile. B: a default that
   answers "not supported"; then `set_flow` fails with that store. I recommend A: A13 must not depend on the store. The
   owner still has question 3 of the page ("is the switch still off?"); pick 1 of `choices.md` answers it with yes.
2. **The switch of a component that was removed and is back under its ID** (`apply_snapshot`). The code puts it on: a
   removal ends all that the graph keeps. In both joins of the models `on` stays as it was, because `requestAdd` does not
   touch it. A: as the code has it. B: as the models have it. I recommend A. The models then need a line, or a sentence
   that they leave it out: **that is the owner's alone.** No rule of the page says it. (The primary, 2026-12-31: B, until
   the owner answers, because an accepted model counts.)
3. **"The graph has taken it"** (answer 2). The first draft of step 16 said that `set_flow` waits for room; the answer says
   that the line follows. A: `set_flow` returns when the graph has the switch in memory. B: it waits for room on the line.
   I recommend A: with B a store that hangs holds the caller for as long. The price of A: with a full line, `Flow::Off` has
   its effect only when there is room. Until then the component can take at most the steps that get room before it.
4. **Is the switch needed for a component in an isolation group?** Not looked at: `set_flow` asks the graph of this
   instance. `plan.md` puts isolation groups in a logged graph under "Later". I recommend to leave it out, and to say so in
   the doc.
