# Plan item 8.2, first half: long random runs on a memory graph

## What this step is
Running example: the source `orders` sends to the query `big-orders`, which sends to the reaction `email`.
- **Today.** Random scripts exist on the flow core, one layer down. None goes through DrasiLib.
- **The design.** The rules of `lib/spec/rules/computation-graph.md` hold whatever a host does, in any order.
  In `graph_flow.qnt` the user acts by `request` and `command`, a component by `fails`, the data by
  `dataStep`, and `allTheRulesHold` holds after each step. `simulate.py` runs this on `tutorial_graphs.qnt`.
- **This step makes** a test program that does the same with the real code on the same graphs. A seed makes a
  script. The rules that can be seen from outside are checked after each line. A defect becomes a small named
  test. The next step runs the same program on a logged graph, after stage 7.

## What is there
Paths are from `drasi-core/`. **The graphs**, `lib/spec/tutorial_graphs.qnt`: sets of (sender, OUT port,
reader), with the names in comments. None has a provider. `CHAIN` (3) and `TRIANGLE` (4) are too small.
| Constant | Components | Shape | Starts empty (B1) |
|---|---|---|---|
| `CONTAINERS_WITH_ALERTS` | 6 | two sources, one through a query, meet in a join | `discord-alerts` |
| `GETTING_STARTED` | 8 | two sources, a join, a reader with two inputs | `log-reaction` |
| `BUILDING_COMFORT` | 9 | four queries in a row, `dashboard` reads several | `console-log` |
| `CURBSIDE` | 10 | two sources, three branches, a join, `dashboard` reads six | none |
| `OBSERVABILITY` | 12 | three sources, two joins one after the other | `console-log` |
- **How tests build them today.** `lib/tests/management/stories/host.rs` reads YAML from
  `lib/tests/fixtures/stories/`, with the real query. `larger_graphs.rs` beside it has a private `Graph` that
  writes YAML. Both belong to the test program `management`, so a new program cannot use them. Copy the way of
  `Database` in `host.rs`: the rows live outside the source, so a new source object can give them again.
- **The test graph**, `components/test-graph/` (`drasi-test-graph`): `TestGraph::from_yaml(..)`,
  `.with_component::<ContinuousQuery>()`, `core()` (the `DrasiLib`), `script(name)`, `advance(..)`, and
  `settled()`, which waits for the revision, `idle` and the `run` of each source, and after 20 s says who
  works. Only the test moves its Graph Time (C8).
- **What a script can order**, `components/scripted/src/script.rs`. Hooks and steps: `fail_next(Hook,
  Error::permanent | retryable)`, `fail_step`, `panic_next`, `hold_step` (a `Gate`: `entered`, `release`),
  `clear`. Sources: `push`, `push_as_of`, `present_state_as_of`. Models: `keep(Keep::Last)`. What happened:
  `records()` (steps that succeeded), `hooks()`, `count`, `objects()`, and on `Scripts` `calls()`, `mark()`,
  `calls_since`. Settings: `setting` (the component begins again), `keptSetting` (a new object that keeps the
  data), `liveSetting` (the same object). A real query has no script.
- **What a host can do**, `lib/src/lib_core/api.rs`: `apply` (a definition, or `Request::merge(..)`),
  `update_component`, `remove_component`, `start_component`, `stop_component`, `set_flow(name, Flow::On | Off
  | Drain)`, `retry_component`, `shutdown`. Every change is best effort. A changed setting is the way to a new
  object. `all_or_nothing` and `withdraw` are only in `overhaul/call-sites.md`.
- **What a host can see**: `needs_fixing` (`Cause`: `component`, `problem`, `cannot`, `holds_back`, `fix`),
  `component` (`state`, `flow`, `late`), and `component_metrics` / `progress_metrics` (`lib/src/status.rs`):
  for each input its `position`, for each OUT port `sent`, `held`, `size` and `readers`. `position` and `sent`
  count from the same beginning. The numbers of two components can be of two moments.
- **The random tests to learn from**, `graph-flow/tests/flow/random_scripts.rs`: `Random` (a number from a
  seed and a count), `Mood` (some lines are seldom in one script), `campaign` (variables make a run longer),
  `reach_everything` (fails when a kind of line never came).
- **The properties of stage 3** are functions in `graph-flow/tests/flow/properties.rs`. They read the inside
  of the flow, which DrasiLib gives to no host: copy the way, not the functions. Visible from outside, in
  whole or in part: `aReaderGetsEachRecordOnceAndInOrder`, `noBufferIsOverItsSize`,
  `aSenderNeverWaitsForAReader`, `aComponentThatFailedForItsErrorIsNamed`, `onlyARequestOfTheUserEndsAnError`,
  `theSwitchIsTheUsers`, `everyWaitHasACauseThatTheGraphNames`, `aGraphWithoutACycleGetsItsStartingData`. Not
  visible: the inside buffer, what a join picks, the Graph Time of a notice.
- **The table of states.** With `DRASI_LIFECYCLE_TRANSITIONS=<file>`, `record_published`
  (`lib/src/graph/component/lifecycle/model.rs`) writes each change of a published state, only with the
  feature `test-support` of `drasi-lib`. `conformance.py` runs only the tests of `drasi-lib`; with `--record
  <file> --partial` it judges a record of any other run.

## Tasks
1. **The program** is a new integration test, `components/test-graph/tests/random_runs/`: `main.rs` (the
   tests), `graphs.rs`, `script.rs` (seed to lines), `run.rs` (carries a line out), `checks.rs`, and
   `findings.rs` when there is one. Cargo finds it by its folder, so NO existing file changes. Do not add
   `rand`. If a file must change, tell main first.
2. **The graphs** are the five with more than four components, as one table in code that writes the YAML:
   buffers of 2, `bootstrap: none` as above, one IN port for each input. A test reads `tutorial_graphs.qnt`
   and fails when the two differ. A graph can be written with scripted models (`Keep::Last`) or queries that
   pass rows on.
3. **The script is made whole before the graph starts**, from the seed and the table only: no clock, no
   address, no order of a hash map, no look at the graph. A line that is not possible at its turn is still
   sent, and the graph must refuse it (P9, F3). So one seed is one script on every machine. The seed does not
   fix the order of tasks inside the graph: the failure text says so.
4. **The lines**, with weights that the seed changes for a whole script:
   - data: one or more inserts, updates or deletes at a source, without a rest between;
   - failures: the next step, `build`, `initialize`, `start`, `stop` or `run` fails for good, fails in a way
     that can pass, or panics; `retry_component`;
   - a slow reader: hold its step, push more than the buffer holds, release; or push past one that is stopped
     or off;
   - the user: start, stop, and the switch to on, off or drain;
   - a best-effort change: remove a component, add it again, change a setting, or several of these at once;
   - `advance`, and `rest` (`TestGraph::settled`, after an `advance` over the window if there is one);
   - later, not in this step: `<STAGE-6: the words of an open change>` (all-or-nothing, withdraw, put-back).
   At most one gate is held. `idle` does not return while a step is held, so only pushes and reads come then,
   and the release comes before the next `rest`.
5. **The checks**: list A after every line, list B after every `rest`.
6. **The end of a script**: release the gate, `clear` the scripts, add what is missing, switch everything on,
   and do what `fix` of each `Cause` says, a bounded number of times, until nothing needs fixing. Each such
   request must be accepted (P13, `fixIsAValidRequest`). Then one closing insert at each source and a rest:
   all are Running, every `position` equals `sent`, and with scripted models each reaction has the closing row
   of each source above it. After `shutdown` each object had one `dispose` (P14).
7. **A failing run prints** the graph, the seed, the number of the line, the rule, what was read, the lines so
   far as numbered text, the state of each component, `needs_fixing`, and the command that runs this seed
   again. Variables: `DRASI_RANDOM_SEED` (the first seed), `DRASI_RANDOM_SCRIPTS` (how many),
   `DRASI_RANDOM_LINES` (stop after so many, to find the shortest failing start by hand).
8. **The size.** nextest calls a test slow at 60 s and stops it after 5 minutes. Write one test for each
   graph, so that they run side by side. Begin with 20 seeds of 60 lines, measure, and set the number so that
   each test stays under 20 s in a debug build. These numbers are a guess, not a measurement. The graph's own
   retry waits in real time (up to 100 ms at first, then longer), so failures that can pass are seldom. A long
   run by hand is the same test with the variables under `cargo test`, which has no such limit.
9. **Everything is reached** in the default run: a reader that lost its place, one that waits under S1, a
   refused push, a refused request, a new object that keeps its data, one that begins again, a Blocked reader,
   a panic. The test fails with the names of what never came.
10. **Show that the checks see something**: with a wrong expectation in your copy, each line of lists A and B
    fails once. Nothing of this stays.
11. **A defect** is not repaired here. Write the smallest test without a seed in `findings.rs`, named after
    its rule, with `#[ignore = "finding <n>: <what is wrong>"]` as in
    `lib/tests/management/stories/getting_started.rs`, and report it with the seed. The random run leaves out
    that one case, at one place in the code that names the finding.
12. **The table of states.** Run once with the record on and judge it with `conformance.py --record <file>
    --partial`. Try `--features drasi-lib/test-support` (not tried by the writer of this brief). A change that
    the model does not have is a defect (task 11), never a new line in `lifecycle_differences.tsv`.
**List A, after every line**
- C2: `held` is at most `size` at each OUT port (`progress_metrics`).
- C2, C6, C9: at one IN port, the numbers of one sender and epoch go up by one (`records()`). A jump comes
  only after the reader began again. A repeat: open point 5.
- B7, A6: at a reader, the epochs of one object of a sender never go back (`records()`).
- S3: a push at a source that is Running and on is taken within a limit, also while a gate is held (`push`).
- F3: a push at a source that is off or stopped is refused, and no reader ever gets it.
- P9: a request is taken or refused as the state says, and a refusal names its fix. Only after a `rest`.
- U2: an accepted change gives a new revision; a refused one leaves revision and definition as they were.
- P3: an object gets no call after its `dispose`, and no `start` after a panic (`calls()`).
**List B, after every rest** (P12: the rest comes within the limit of `settled`)
- P13, W2, W3: a Running component has no cause. A Pending or Blocked one has a cause that holds it back. A
  Failed or CreationFailed one is itself the component of a cause. A Stopped one was stopped by the host.
- G7, S1, G2: each `position` equals `sent` of the sender, or it or one above it is not Running or not on.
- S3, S5, G9: a reader with `TooSlow` is Failed until a start request, and the problem names the input.
- P4, G2: after only a stop or failure of one component, no other got a hook (`calls_since`).
- P5: a reader of a removed sender is Blocked, was stopped with `Drain` if started, and has its object.
- G3: `flow` is as the host's last command set it, over stops and failures. After a drain, read what F2 says.
- V1: what `apply` answered in `findings.will_wait` is what the graph then waits for, if nothing failed since.

## Decided for you
- Public API only: root `AGENTS.md`. Fixed seeds, and checks after each step: `plan.md`, 8.2.
- `idle` waits for the graph's own retries, and not for a reader that cannot process: `choices.md`, 49.
- A sender never waits; a reader that falls off is Failed until a start request: S3, G9, register line 100.
  One that lost its place while stopped is Failed at its next start; the start after that ends it.
- A failing check is a finding, and no check is made weaker to pass: `lib/spec/AGENTS.md`, "Integrity".

## Not in this step
The logged graph, a restart of the process, a provider (B3), stores, the words of stage 6, a repair, and any
change in `lib/`, `graph-runner/`, `graph-flow/` or a model.

## Tests
- `g7_s3_c2_random_runs_of_high_risk_containers`, and the same for `getting_started`, `building_comfort`,
  `curbside_pickup` and `observability`: lists A and B and the end hold for every seed, with scripted models.
- `g7_c2_random_runs_with_real_queries`: Getting Started, without the checks that need a script of a model.
- `c5_random_runs_with_a_window`: High Risk Containers, scripted, with `reorderWindowMs`: `advance` lets go
  what a join holds back (C5), and then G7 holds.
- `b2_b4_a_reaction_has_the_rows_of_its_sources`: at the end, the last load of a reaction and the changes
  after it give the rows outside. One marker row is never deleted, so every load shows.
- `the_graphs_are_those_of_the_model` (task 2) and `one_seed_gives_one_script` (task 3).

## Open points for main
1. **Scripted models or real queries.** `plan.md` 8.1 builds these graphs "from the query component", and 8.2
   says "on those graphs". No hook of a query can be made to fail. (a) Scripted on five graphs and queries on
   one, as drafted; (b) queries on all, failures at sources and reactions only; (c) both on all.
2. **The window.** The models use a window of 1; a definition has 0 by default. Finding 1 of plan 8.1 (choice
   19) makes a query with a window wait all of it for each record. (a) A window on one scripted graph only, as
   drafted; (b) also with queries, after an answer to finding 1.
3. **Rule G10** (`plan.md`, 3.9) is not merged. With it, a Running reader that starts empty waits for a sender
   without an object. `choices.md` gives that wait a field of its own on `ComponentInfo`, whose name is open.
   List B then needs it. (a) This step before part 3 of G10, and main adds the line; (b) after it.
4. **Where the program lives.** (a) `drasi-test-graph`, as drafted: no file changes, and the states are judged
   by hand; (b) the same, and `conformance.py` also runs this package; (c) `lib/tests/random_runs/`, which
   `conformance.py` runs already, but without `TestGraph` or with a new dev-dependency in `lib/Cargo.toml`.
5. **A record that comes again.** The property says once and in order. The text of `Record::id` says that a
   record comes again when the graph did not take the step, also when the step succeeded. Is a repeat with no
   stop, failure or command before it a finding? (a) Yes; (b) no, that text has no such limit.
6. **The task text and the tree.** There is no folder `graph-flow/tests/flow/properties/`, only
   `properties.rs`. The clock that a test moves is in `drasi-test-graph`.
