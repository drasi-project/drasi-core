# Stage 7, step 16b, part 2: the switch is as the user left it

STEP 7-16b-2: `set_flow` works in every state of a component, and after a restart or a crash each switch is as the user
left it, in a memory graph and in a logged graph.

It follows 8.2-name, part 2a, and its engineer does it, because that step has made the book of the switches
(`Running::switched_off` in `controller/data_flow.rs`). It counts over `drafts/stage-7-step-16b-2.md`, which was written
before. A fault that you meet beside your tasks is one line in your report.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run every
cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo
command at a time.

**Who works beside you.** The parts 1 and 3 of 16b change `controller/data_flow.rs` and `data_flow/logged.rs` in another copy,
and the put-back changes `open_change.rs`. Change only your lines there, and move and rename nothing.

## Read first

- `lib/spec/AGENTS.md`; the rules F1, F2, G3, A13, A14 and LG5 in `lib/spec/rules/computation-graph.md`; the unit rules 6,
  24, 26 and 47 to 49.
- `command` and `crash` in `lib/spec/graph_flow_logged.qnt`: `on` is the switch as the user set it. A command sets it in
  every state, and only for a component that runs it goes on the line of writes. A crash leaves it.
- `ConfigurationSession` and `CommittedConfiguration` in `lib/src/management/store.rs`, `StoredConfiguration` in
  `journal.rs`, `KeepingSession` in `keeping.rs`, and how 6-C1 keeps `beginning` out of a snapshot and an export.

## The case

`orders` -> `big-orders` -> `email`. The user turns the switch of `big-orders` off, because a report must not change for
an hour. In that hour the process restarts, and today every switch is on again. `set_flow` also fails today for a
component that the runner does not have: because its plugin is missing, its store is away or the line is full.

**The rule.** "A command sets the switch of a component in any state" (G3). After a restart each switch is as the user
left it, and a drain that was running is over: the switch is off (A13). The configuration store keeps it at once (LG5). It
is an operation and no change: no revision, and no part of the definition (unit rule 6).

## The tasks, in this order

1. **The configuration store keeps the switches: one call more.** In the form of `end_change`:

   ```rust
   /// Durably keeps the switch of a component. The revision, the journal and everything else stay.
   async fn set_switch(&self, component: &ComponentId, is_on: bool) -> anyhow::Result<CommittedConfiguration>;
   ```

   It has no default, so a store that forgets it does not compile. `CommittedConfiguration` gets `switched_off`, a set of
   component IDs, and `StoredConfiguration::set_switch` does the work for the stores that use it. A snapshot and an export
   have none. `Flow::Drain` is kept as off. When the keeping ends (`commit_and_end`), the switches of that moment go along
   into memory, and a later command writes nothing to the disk. The stores in the build: `memory.rs`, `keeping.rs`,
   `lib/tests/support/kept_store.rs` and the ones of four tests; `components/config_stores/redb` is out of the build until
   stage 10: leave it.
2. **`set_flow` stores first and then tells the graph.** When the store refuses, `set_flow` answers with its error and
   nothing has changed. Two calls for one component at the same time end in one order: the store and the graph have the
   same last word. A change that is being carried out does not hold it back.
3. **The book is there from the beginning.** The instance reads it with its configuration and gives it to the graph, so the
   first plan of each component has its switch: in a memory graph, and at the start of a logged one
   (`whole_graph(.., switched_on)`, also for a place holder). In a logged graph the book is there before the runner is.
4. **`set_flow` answers Ok for every component that the configuration has, in every state**, and `NotFound` for any other
   name. What the runner cannot take now it gets later: with its next object (`gives_its_switch`), or when the line has
   room, in the way of part 1. It returns when the store and the graph have the switch, and does not wait for the line.
5. **The runner takes the command for a place holder.** `World::command` (`graph-runner/src/world.rs`) calls
   `require_a_plan`, and a command needs none. The table in `graph-runner/src/lib.rs` and the test
   `lg2_a_call_that_needs_the_plan_of_a_place_holder_is_refused` say otherwise: correct both.
6. **What a host reads.** `ComponentInfo::flow` is On or Off as the user set it, also for a component that is not in the flow.
7. **The words** of `set_flow`, of `Flow` and of the store: what survives.

**Decided by the primary.** (a) A component that was removed and comes back under its ID keeps the switch as the user set
it, as the models have it, also over a restart. So the record does not go with the removal; what is left of a component
that never comes back is a few bytes. (b) One call and not two: `load` answers with the whole record as for the directives
and the open change. Both are in `choices.md` for the owner. (c) Isolation groups: the switch of a component that a child
instance runs is not in this step; the doc of `set_flow` says it.

## The tests

Through the public API in a memory graph, with `KeptStore`, in `lib/tests/management/flow_at_a_component.rs`:

| Test | What it shows |
|---|---|
| `a13_a_switch_is_as_the_user_left_it_after_a_restart` | off, on again, off a second time, and a drain that was running |
| `g3_a_switch_is_set_in_every_state` | Pending because its plugin is missing, CreationFailed, Blocked, Stopped, Failed. `component()` says Off at once, and it is off when the component runs |
| `lg5_a_switch_that_the_store_does_not_take_changes_nothing` | the error of the store, and data still flows |
| `lg5_two_commands_at_once_end_in_one_order` | four threads; after a restart the switch is as `component()` said before |
| `u6_a_switch_is_in_no_revision_no_snapshot_and_no_export` | and a snapshot that is applied leaves it |
| `u47_a_switch_is_in_memory_when_the_keeping_has_ended` (`keeping_ends.rs`) | the next instance has the switch from before that point |

In `controller/tests/logged.rs`: `lg5_a_switch_that_is_off_stays_off` (a shutdown, and a crash with 0 and 2 steps behind;
when it is on again each order comes once), `l2_set_flow_returns_while_the_store_is_behind`,
`lg5_a_switch_that_is_set_before_the_log_is_open_counts`. In `graph-runner/tests/runner/begins_from_store.rs`:
`lg5_a_place_holder_takes_a_command`.

## Done means

fmt; clippy of `drasi-lib`, `drasi-test-graph` and `drasi-graph-runner` with `--all-targets -- -D warnings`;
`python3 ci/check_code_names.py`; the tests of the runner; `python3 lib/spec/conformance.py` once, 0 known differences, 0
not allowed; each new or changed test 50 times with 16 at once, and `lg5_two_commands_at_once_end_in_one_order` 400 times.
The long random runs are the primary's.

120 minutes. Stop then and report where you are. The report: the way of a command, each step from `set_flow` to the runner
and what is stored where; what changed; each new test with what it said before; your decisions; and one line for each
thing that you found and left.
