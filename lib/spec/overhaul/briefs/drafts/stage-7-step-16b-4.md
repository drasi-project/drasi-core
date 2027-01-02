# Stage 7, step 16b, part 4: a start erases only what a host gave up, and the pruning leaves the log alone

STEP 7-16b-4: at a start on a log with data, nothing is erased but what the definition lacks and what a change of a host
has lost; every component that can run does; and the pruning of old owners says nothing false about the log.

**Replaced on 2027-01-01 by `../stage-7-step-16b-4.md` (the runner) and `../stage-7-step-16b-5.md` (the engine).**

DRAFT of 2026-12-31. The order of the six parts and the map of the plan's points are in
`drafts/stage-7-step-16b-1.md`. This part comes after part 3: the open erases of part 3 say which loss a host has
accepted. It comes after the management repairs, step C, too, which changes `pruning.rs`. The code was read while another
engineer changed it: look for each name again. "Read" means read in the code, and nothing was run. Short: `ctl/` is
`lib/src/graph/engine/controller/`, `gr/` is `graph-runner/src/`. A *plan* is the `ComponentPlan` that the runner needs. A
*place holder* is a component of the definition that has no plan now: its data stays, and only it waits.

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
- The rules K2, P4, P10, B3, A10, G6, L4 and LG2 to LG5 in `lib/spec/rules/computation-graph.md`.
- `crash` and `follow` in `lib/spec/graph_flow_logged.qnt`. No model has a plugin or a port that changes.
- `choices.md`: "The engine names the components without a plan" (its one rule, and picks 3 and 4) and "A sender whose
  kind lost the port that a reader reads", the last sentence.
- `makes_the_logged_runner`, `whole_graph` and `without_a_plan` in `ctl/data_flow/logged.rs`; `World::planned` in
  `gr/world/from_store.rs`; `with_other_ports` in `graph-flow/src/log.rs`; `OwnerRecords` in
  `lib/src/management/pruning.rs`.

## Tasks

1. **A component whose kind has other OUT ports than its data keeps its data** (P10, G6). *Open point 1: start only when
   the primary has answered it.*
   - Example: `big-orders` has an OUT port `out` that nobody reads. A new version of its plugin calls the port `other`. The
     host has changed nothing, and starts the process again.
   - Today (read): the flow core erases such a component in the first write (`with_other_ports`), and its readers begin
     again. The engine sees only a lost port that a connection of the definition names (`without_a_plan`), because the
     log alone knows the other ones. The same happens when the new version has one port *more*.
   - The rule of 16a, part 3: only a removal from the definition, or a change of a host that loses the data, erases. The
     open erases of part 3 tell the two apart.
   - After it: such a component is a place holder with a cause of its own. The cause names the ports of its data and those
     of its kind, and the three ways out: the plugin that has the ports, `begin_again("big-orders")`, or another
     definition. A component whose erase is open begins again with the new ports, as today.
   - *What the runner lacks: about 25 lines*, in `gr/world/from_store.rs` and `gr/error.rs`. `World::planned` has the plans
     and the stored rows before anything is written. It refuses the graph with one error that names every component whose
     OUT ports or ports for notices are not those of its rows and that is not in `open_erases`
     (`has_the_same_ports` in `gr/world/without_a_plan.rs` compares two sets of ports). Nothing changes in the flow core.
     The runner test `g6_ports_that_changed_while_the_process_was_down_begin_again` then needs an open erase: say so in
     the report, and show the refusal in a test of its own.
   - An input that the log has and the definition lacks stays as it is: the reader begins again. That happens when the
     sender of `email` was removed. `email` would begin again with its next sender in any case (B7). By reading only.
2. **What only the logged runner refuses holds back one component, not the graph** (P4).
   - Today (read): `Runner::logged` takes the whole graph or nothing. When it refuses something that the trial runner took,
     every component waits, and the cause is the text of the runner.
   - After it: the components that the error names go into `without_a_plan`, each with that text as its reason, and the
     engine tries again. A refusal has written nothing, so this is safe. Each component is moved at most once. When an
     error names no component, all wait, as today. Each try reads the whole log, so an error names all that it can at
     once, and all tries have the one time limit that `begins` has now.
   - Look which errors `World::planned` and `World::begins_from` can give, and list them in the report. Some have the ID of
     the component (`UnknownComponent`), some its name (`NoSuchPort`); a name is the name of one component (K1).
3. **A reader that has loaded goes on beside its bootstrap provider without a plan** (K2, P4, A10).
   - Example: `big-orders` has loaded from the provider `history`. The next process lacks the plugin of `history`.
   - Today (read): `without_a_plan` puts `big-orders` into the list because of its provider, so it is a place holder and is
     CreationFailed. The rules let it run: a producer that is not built changes nothing for its reader, and a provider is
     no sender.
   - After it: `big-orders` gets its plan, which names `history`, and goes on. `history` is Pending, and is the only cause.
     The runner can do it (read: `World::planned` adds the place holders first, and a plan can name one). The trial runner
     knows no provider without a plan, so there the plan names none.
   - A reader that has not loaded runs too, and waits for the data of `history` until a process has the plugin.
   - When the log has nothing of `history`, `Runner::logged` refuses the plan (`UnknownComponent`, the ID of the provider).
     Then the reader is a place holder, by task 2, with the provider in its reason.
   - The test `lg2_a_reader_of_a_provider_without_a_plan_keeps_its_data` asserts today's way. It is replaced: one line in
     `lib/spec/overhaul/deleted-tests.tsv`.
4. **The pruning of old owners leaves the log alone** (LG3). In a logged graph all data of the components is in the log,
   and the log erases by itself what the definition lacks.
   - Today (read): the driver writes the owner record into every persistent store of the definition, so also into `disk`
     (`OwnerRecords::have_the_owners`), before the graph has opened it. A store that keeps logs only, as the scripted one,
     answers `NotSupported`. Then each change logs a warning, and `status().orphan_cleanup` calls `disk` unavailable, although
     nothing is wrong. RocksDB takes the record, and its list of owners leaves the logs out
     (`components/state-stores/rocksdb/src/owners.rs`).
   - After it: the store of the log (`DesiredTopology::log`) gets no owner record, is not opened for one, and is not in the
     report. By reading, no other owner can have data there. Look again at the resources that DrasiLib makes itself
     (`resource_owner_id`): if one can keep data in that store, stop and report.
   - Other persistent stores of the definition stay as they are. A memory graph does not change.
5. **The words**: the head of `ctl/data_flow/logged.rs` and of `pruning.rs`, the docs of `Runner::logged` and of `gr/lib.rs`
   ("A component whose inputs or whose OUT ports are not those .."), and the sentences of `lib/AGENTS.md` on the logged
   graph and on "Orphan pruning".

**Not in this part**: a plan that comes in the same process, so `begin_again` of task 1 has its effect at the next start
until part 5; the folder of the log when a graph is deleted (`plan.md`, stage 7, item 6). In a memory graph a reader whose
provider has no plan is not built today, because `Runner::add` refuses it (read): report it, and do not repair it here.

You may change: `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/tests/logged.rs`, `gr/world/from_store.rs`,
`gr/world/without_a_plan.rs`, `gr/error.rs`, the docs of `gr/{lib,runner,beginning}.rs`,
`graph-runner/tests/runner/begins_from_store.rs`, `lib/src/management/pruning.rs` and `pruning/tests.rs`, `lib/AGENTS.md`,
and `lib/spec/overhaul/deleted-tests.tsv`. Never `graph-flow/`, a model or a rules page. No new public name of `drasi-lib`.

## Tests

In `ctl/tests/logged.rs`, with `Shop::new(COUNTED)`, and `OtherPort` as the other version of the kind.
- `lg2_a_component_whose_kind_has_other_ports_keeps_its_data`: a graph without `email`. In the second process `orders` runs,
  `big-orders` waits with its cause, and its rows are as before. The third process has the first version: the count goes on.
  Once with a port that is lost, and once with a port more.
- `g6_begin_again_takes_the_new_ports`: in the second process `begin_again("big-orders")`; the third one has the other
  version still: `big-orders` runs with the new port and counts from 1, and the log has nothing of the old port.
- `lg2_what_the_logged_runner_refuses_holds_back_one_component`: two components at once that only the logged runner
  refuses; the others run, and each of the two has its own cause.
- `k2_a_reader_that_has_loaded_goes_on_beside_a_provider_without_a_plan`: `big-orders` runs and counts, `history` is the one
  cause, and nothing is loaded again in the third process.
- `k2_a_reader_that_has_not_loaded_waits_for_its_provider`: the load was cut (`crash_at_write`); without the plugin of
  `history` nothing is counted; with it `big-orders` loads once.
- `lg3_the_pruning_says_nothing_of_the_log`: `email` is removed, and the process starts again. `orphan_cleanup` is done, has
  no orphan and does not name `disk`. On the scripted store and on RocksDB (`on_disk`).

In `graph-runner/tests/runner/begins_from_store.rs`: `g6_other_ports_without_an_open_erase_are_refused`: with nothing
written, and with two components in one error.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-flow` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` | all pass |
| `new-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'test(/logged/) + test(/pruning/)' --stress-count 20` | all pass |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, a need to
change the flow core, or a warning of `timed.py`. Stop after 150 minutes of wall time and report where you are.

## The report

```text
STEP 7-16b-4: done | not done | blocked
For each reason for which a component waits at a start: its state, its cause, and what the log has of it
The errors of Runner::logged: <each, whether it names a component, and what the engine does>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```

## Open points for the primary

1. **A new version of a plugin has other OUT ports, and no host asked for a loss** (task 1). `choices.md` leaves it to this
   step. A: the component keeps its data and waits, until a person says `begin_again`, changes the definition or brings the
   earlier plugin back. B: it begins again and its data is erased, as today (your pick of stage 7, step 13). C: A for a port
   that went, B for a port that came. I recommend A: a start never erases what no host gave up. The price: after an update
   of a plugin that has one port more, each such component stands still until a person acts. No model has a port that
   changes, so no model changes.
2. **`disk` in the report of the pruning** (task 4). A: it is left out. B: it is listed as a store in which nothing is
   pruned (`Unlisted`). I recommend A: B reads like a fault. A host reads the state of `disk` in 16c.
3. **A reader that has not loaded, beside a provider without a plan** (task 3). A: it is Running and waits for its data (P4,
   G2). B: it is a place holder and CreationFailed, with the provider as its cause, as today. I recommend A. With A the list
   of what needs fixing names `history` only.
