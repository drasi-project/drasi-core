# Stage 8, step 6, `moments`: the watcher finds a component and a port without a name

STEP 8.6-moments: the runner asks its watcher once for each component, and a moment then says a port by its place. A
moment allocates nothing, and nobody makes one that the watcher does not want.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes first. It changes the runner
only. **120 minutes.**

## Why it is needed

The plan has one rule for the subscriber (step `counters`): no name is looked up for a record. With the watcher of today
it cannot keep that. One order goes through `orders` -> `email`. The runner tells six moments of it: `Pushed` and `Sent`
of `orders`, `Taken`, `StepBegan`, `Processed` and `StepEnded` of `email`. Each names its component by the id and its
port by the name (read: `graph-runner/src/watch.rs`). The subscriber has one counter for each port of each component, so
it would look both up six times for one order, in a map that all threads share.

A moment also costs something before anybody hears it. That is a part of the 17 in 100 (read; how much each costs is not
measured):

- Each has a copy of the id of the component, and most have one of the name of the port.
- `StepWatch::begins` makes a new name for the port, copies the id of the record twice, and puts the step on the heap.
- `told_of_a_push`, `told_of_a_record` and `sent_by` (`world/watched.rs`) each make a new list, and `World::moments`
  gives the whole list away at each opening of the lock, so the next moment makes a new one.

## Read first

- `graph-runner/src/watch.rs`, all of it, and `world/watched.rs`; `Locked` and `Unlocked` in `shared.rs`; `StepWatch` in
  `work.rs`; the refused pushes in `side.rs`; `briefs/observation-o3.md`, what the watcher promises.
- `graph-runner/tests/runner/watch.rs`: 25 tests. What they show stays.

## Tasks

1. **Measure first**, without and with `-- --watch`: `cargo bench --locked -p drasi-graph-runner -- "hop," chain`. Keep
   the program (the common part says where). It is the "before" of every later step too.
2. **One watcher for each component.** The trait has two parts:

   ```rust
   pub trait Watcher: Send + Sync {
       /// The graph has this component now, or it has other ports now. The answer hears of it from here on.
       /// None: nobody wants to hear of it. Never under the lock of the graph.
       fn watches(&self, component: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>>;
       /// What is about the graph and about no component: a write of the log.
       fn sees(&self, _: GraphMoment) {}
   }
   pub trait ComponentWatcher: Send + Sync {
       fn sees(&self, moment: Moment<'_>);
   }
   ```

   `Watched` has the id of the component and its IN ports, its OUT ports and its ports for notices, each list in one
   order. A `Moment` names no component, and a port by its place in that list. The names are a proposal: take better
   ones if you find them, and say so.
   - Example: `orders` has the OUT ports `[out]`. The watcher makes the counter of `C(orders), port="out"` once. At each
     `Sent { port: 0, .. }` it adds to the counter at the place 0.
   - The runner keeps the answer in the node of the component. It asks where a node gets its ports: `World::adds`, the
     exchange of an object (`world/exchange.rs`), a component that had no plan (`world/without_a_plan.rs`), a new plan
     (`world/replan.rs`), and each component of the whole graph with which `Runner::logged` begins. The call is code of
     the host: it is made before the lock is taken, and its panic ends in the runner, as the one of a moment does.
   - An OUT port has its number already (`PortId::port`). An IN port gets one when it is connected (`World::in_ports`).
   - `Slow` and `PlaceLost` keep the id of the sender and the name of its port: they are rare. So does the `port` of a
     refused push: none for a port that the component does not have.
3. **A moment allocates nothing.** `StepBegan` lends the id of the record; `StepEnded` has none, because a component
   does one step at a time, so its step is the one that began last. What a push or a step has to tell goes into the list
   of the world at once, and is taken out again when the flow refuses. The thread keeps one empty list, and the world
   gets it for the full one when the lock opens.
4. **Who does not want a moment does not pay for it.** No series needs `Taken` or `StepBegan`; the spans of a later step
   need the second. The watcher of a component says once, when it is made, whether it wants them.
5. **What the trait promises stays**, and its documentation says it in the new words: after the lock is open, on the
   task that did the work, the order within one component, each increase once, a panic ends in the runner.
6. **The bench.** `Counts` in `benches/speed/count.rs` becomes what the subscriber will be: one for each component, with
   one atomic counter for each port and each kind of change. A hop is then five adds and one time. Measure again.

You may change: `graph-runner/src/` (the files above, `runner.rs`, `world.rs`, `world/{load, notices, on_the_line}.rs`,
`session.rs` and the docs of `lib.rs`), `graph-runner/tests/runner/`, `graph-runner/benches/speed/`, and
`deleted-tests.tsv`. Not `graph-flow/`, not `lib/`, no model and no rules page. The new public names are those of
the second task.

## Tests

The tests of the watcher keep their names and what they show. Their helper `Seen` takes each moment with the id and the
name that `watches` gave it, so that `short` prints the same lines. These are new, in
`graph-runner/tests/runner/watch.rs`:

| Test | Shows |
|---|---|
| `a_component_with_other_ports_is_asked_about_again` | `big-orders` gets an object with a second OUT port `small`: the watcher is asked again, and a record of `small` is at its place |
| `a_component_that_had_no_plan_is_asked_about_when_it_has_one` | the same for `world/without_a_plan.rs`, in a logged graph |
| `the_watcher_is_asked_without_the_lock` | a watcher that asks the runner for the ports while it is asked does not hang |
| `a_watcher_that_panics_when_it_is_asked_stops_nothing` | the component works, and nobody hears of it |
| `who_wants_no_takes_hears_none` | task 4, and the other moments come as before |

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-runner` | `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`. The crate is built for itself: its own tests are what this step changes | all pass |
| `lib-builds` | `cargo check --locked -p drasi-lib -p drasi-test-graph --tests`, once | no error |
| `new-tests` | the five, and `a_watcher_that_asks_the_runner_does_not_hang`, 20 times | 0 failed |
| `speed-off` | a hop and a chain without a watcher, in instructions for a record | at most 0.2 in 100 more than before |
| `speed-watched` | the same with `--watch`, in records a second, before and after in turns, three times each | the goal: a hop at most 10 in 100 slower than without a watcher, a chain at most 20 (before: 17 and 33). If you do not reach it, report the numbers and what the time goes to |
| `allocations` | what the bench prints for a record with `--watch` | the same as without a watcher |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
