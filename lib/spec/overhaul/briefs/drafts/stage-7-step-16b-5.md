# Stage 7, step 16b, part 5: other ports and inputs, and a plan that comes

STEP 7-16b-5: in a logged graph a best-effort change can give a component other ports, another way to start or other
inputs, and a component that had no plan gets one without a new process.

**Replaced on 2027-01-01 by `../stage-7-step-16b-4.md` (the runner) and `../stage-7-step-16b-5.md` (the engine).**

DRAFT of 2026-12-31. The order of the six parts and the map of the plan's points are in
`drafts/stage-7-step-16b-1.md`. This part comes last: it erases through the line (part 3), makes each call later that has
no room (part 1), and gives `begin_again` of part 4 its effect at once. The code was read while another engineer changed
it: look for each name again. "Read" means read in the code, and nothing was run. Short: `ctl/` is
`lib/src/graph/engine/controller/`, `gr/` is `graph-runner/src/`. A *plan* is the `ComponentPlan` that the runner needs. A
*place holder* is a component of the definition that had no plan when the process began.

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
- The rules K2, T4, P4, P7, B6, B7, G6, LG2 and LG3 in `lib/spec/rules/computation-graph.md`; the unit rules 12, 14, 50, 61.
- `follow` and `begunAgain` in `lib/spec/graph_flow_logged.qnt`. No model joins a change of a host with the logged graph.
- `choices.md`: "A logged graph with data", pick 3; "The runner keeps a component that has no plan at the start" and "The
  place holder of the runner".
- The head of `gr/lib.rs`: the table "A graph that changes while data flows", the two rows for a logged graph, and "A
  component without a plan". `Runner::gets_its_plan` in `gr/runner.rs`.
- `can_be_beside`, `follows` and `other_set` in `ctl/reconcile/preview.rs`; `Places::follow` and `Places::holds_places` in
  `ctl/data_flow.rs`; `plan_by_loss` and `ports_change` in `lib/src/graph/engine/update_plan.rs`.

## Tasks

1. **Other ports, another way to start, other sizes or other inputs are a loss that goes through the line** (pick 3; LG3,
   G6). Example: a best-effort change gives `big-orders` a second OUT port, or makes it read `returns` too. `email` reads it.
   - Today (read): the preview of the engine plans a new object beside the old one (`is_built_beside` does not ask if the
     graph is logged). `DataFlow::new_place` calls `Runner::prepares`, which answers `NotInALoggedGraph`. That is a build
     that failed, so the old object goes on for good (unit rule 50), and no retry helps.
   - After it, in this order: `email` and `big-orders` stop; both are disposed, and each loses its data through the line
     (part 3); with other ports the follow takes the connections away, removes `big-orders` and adds it with its new plan,
     and with other inputs only the connections change; then both get a new object. `big-orders` begins again with a new
     epoch. `orders` is not touched.
   - Which readers get a new object: with other ports of `big-orders` each direct reader that has data, as in a memory graph
     for a component that leaves the flow and comes back (`follows`). With other inputs none: `email` keeps its object and
     restarts when `big-orders` begins (B7). A reader further down restarts by B7 too.
   - *What the runner lacks: about 10 lines.* "Has run" is not enough here. `DataFlow::has_run` is about this process, and
     `email`, stopped since the start, has data of an earlier one. Then the runner refuses each change of its connections
     (`ReaderHasRun`). `World::has_data` knows it and is private: a field of `ComponentFlow` can say it.
   - The preview for a host is right already (read: `plan_by_loss` and `Basis::losses` do not look at the kind of graph).
   - In an all-or-nothing change it stays a build that failed, so the change is put back (`checks_place`; decided in stage
     6, step 8). `prepares` and `built_with` are not called in a logged graph any more, but for that look.
2. **A plan that comes in the same process** (P10, LG2, G6). Example: the type of `big-orders` refused the stored
   `size: 0`. A new definition says `size: 1`. Today (read): `Places::holds_places` marks it `WaitsForTheNextProcess`, and its
   cause says that it goes on at the next start. After it the result is the same as if the process had begun with the new
   definition:

   | The new definition gives `big-orders` | What the engine does |
   |---|---|
   | the ports that the log has, and the change keeps its data | `gets_its_plan`, `connect` for what waited (`inputs_not_connected`), and the first object goes on |
   | the same ports, and the change loses its data (the type or `begin_again` says so) | the same, and the loss of part 3 before the first object |
   | other OUT ports | its readers that have data first, as in task 1; then `gets_its_plan` makes it begin again |
   | another way to start, or another window | it is a loss in every case (`plan_by_loss`): it leaves, and comes with `Runner::add`, as in task 1 |
   | a plan that the trial runner refuses | it stays a place holder, CreationFailed with that reason |
   | any of these, and no room | it waits, in the way of part 1 |

   So `OtherDefinition`, `NoSuchPort` and `ReaderHasRun` of `gets_its_plan` never reach a host: each means that a step of
   the table was left out. No new call of the flow core is needed (open point 1).
3. **A component that had a plan and has none now keeps its place.** Example: a setting that decides the ports of
   `big-orders` gets its value from `vault`, which is away, and `big-orders` has no object. Today (read): `Places::follow`
   counts it among those that go. After it: nothing of it goes. It keeps its plan, its connections and its data, with the
   reason, until its ports can be read. Then it is as in the table.
4. **A cause at the sender ends with it** (T4). In the test `lg2_a_sender_that_lost_the_port_of_a_reader_keeps_its_data`
   `email` is CreationFailed, because the kind of `big-orders` lost the port. A new definition gives `big-orders` a kind or
   settings with that port. By reading, nothing builds `email` again: its own definition did not change, and the failure is
   one that no retry of the graph ends. After it the graph builds `email` by itself, and the old cause is gone.
5. **A removed place holder that is back under its ID** (LG3). `big-orders` is removed while `email` still reads it, and
   `apply_snapshot` brings it back. By reading it waits for the next process. After it: with a plan it is as in the table,
   and begins with a new epoch, because its data was erased. Without one it is Pending for its plugin and has no data.
6. **The words.** `PlaceHolder::WaitsForTheNextProcess` and `GOES_ON_LATER` go. The head of `ctl/data_flow/logged.rs`,
   `follow_graph`, and in `lib/AGENTS.md` "It stays one until the next process".

**Not in this part**: a component that keeps its data when it gets one port more (question 9 of the page says no); an
all-or-nothing change with other ports; `graph-flow/`.

You may change: `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/reconcile/{preview,execute,waits,realize}.rs`,
`ctl/{deploy,dependencies}.rs`, `lib/src/graph/component_stores.rs`, `gr/runner.rs` and `gr/world.rs` (the one field), the
docs of `gr/lib.rs`,
`ctl/tests/logged.rs`, `lib/AGENTS.md`, and `lib/spec/overhaul/deleted-tests.tsv`. Nothing else, and never a model or a rules
page. No new public name of `drasi-lib`.

## Tests

In `ctl/tests/logged.rs`. Write a kind in the test module whose setting decides its OUT ports. With 0 and 2 steps behind.
- `lg3_other_ports_begin_again_through_the_line`: `email` gets each later order once; the log has the new port and nothing of
  the old epoch; `orders` keeps its object.
- `lg3_another_input_begins_again_through_the_line`: `big-orders` reads `returns` too; `email` keeps its object.
- `lg3_another_way_to_start_begins_again_through_the_line`: `bootstrap: none` becomes the present state of `orders`.
- `lg3_a_crash_in_an_exchange_of_ports_leaves_a_graph_that_goes_on`: a crash at each write of the change. The next process
  has the new ports, nothing of the old count, and no cause.
- `lg3_a_reader_that_was_stopped_since_the_start_begins_again_too`: `email` is stopped and has data of the process before.
- `u12_the_preview_says_what_other_ports_lose`: `big-orders` and `email`, and the change then loses exactly that.
- `u5_other_ports_in_a_whole_change_put_it_back`: the data, the numbers and the objects stay.
- `lg2_a_plan_that_comes_goes_on`: replaces `lg2_a_place_holder_stays_one_until_the_next_process`. The count, the numbers and
  the epoch go on, in the same process.
- `g6_a_plan_that_comes_with_other_ports_begins_again`, while `email` runs; and the same with another way to start.
- `g6_begin_again_gives_a_place_holder_its_new_ports_at_once`: the case of part 4, without a third process.
- `t4_a_reader_is_built_again_when_its_sender_has_the_port`, with no request and no old cause.
- `lg2_a_component_that_loses_its_plan_keeps_its_place`.
- `lg3_a_removed_place_holder_comes_back_under_its_id`: with a plan and without one.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-flow` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` | all pass |
| `new-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'test(/logged/)' --stress-count 20` | all pass |
| `repeat` | `LIMIT=60 repeat.py`: each new test, 400 runs with 24 at once | 0 failed, none hung |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | 0 failed, or only what failed before your change |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, a need to change
the flow core, or a warning of `timed.py`. Stop after 210 minutes of wall time and report where you are. If the time is short,
tasks 3 to 5 can be left whole, with their tests: say so.

## The report

```text
STEP 7-16b-5: done | not done | blocked
The order of the calls of the runner for other ports and for other inputs, and what a crash after each leaves
Each row of the table of task 2: <what the code does, and the test>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```

## Open points for the primary

1. **Another way to start or another window, for a component that keeps its data.** The plan names a new call of the flow core
   of about 25 lines. A: it is not built. Every such change is a loss already, in both kinds of graph, so the component
   leaves and comes again. B: it is built, and only a change of the window keeps the data. I recommend A. B would change what
   G6 means for the flow settings: **that is the owner's alone.**
2. **What `email` shows while only its sender is at fault** (task 4). A: Pending, with the sender in the cause, as any
   component that waits for another part. B: CreationFailed, as 16a built it. I recommend A: a failure asks a person to act
   on `email`, and there is nothing to do there. Two tests of 16a then assert another state.
3. **A reader whose port goes** (P7). `big-orders` gets ports without `out`, and `email` reads it. `email` is Blocked, and its
   data is lost: the runner cannot take the connection away from a reader that has data. By reading, the preview does not
   list `email`, because after the change no connection leads to it, and a memory graph has the same gap. A: the preview lists
   it (unit rules 12 and 14), as a small repair for both kinds. B: only the docs say it. I recommend A, as a step of its own.
- **A call that the runner takes while another one waits for the store** (`steps_behind: 0`): repaired in the runner on
  2027-01-01 (7-plans-repair, part 2). `renamed` and `names_provider` change the plan that waits too, and the last call
  counts; a provider on its way out is `UnknownComponent` at once. One trap is left for this step: **`graph_side`** of a
  component whose `replan` waits answers `Ok`, and that side is refused when it is used after the plan has come ("the work
  that this was made for has ended"); during a waiting `gets_its_plan` that begins again it says `HasNoPlan`. So DrasiLib
  asks for the side only when the call of the plan is done, or the runner holds it back.
