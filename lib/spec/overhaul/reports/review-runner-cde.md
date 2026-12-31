# Review of `drasi-graph-runner` (frozen copy `runner-cde`)

Only read. No build and no test was run, so no finding was reproduced.
Places are in the frozen copy. `src/` means `graph-runner/src/`, `tests/` means `graph-runner/tests/runner/`, `flow/` means `graph-flow/src/`.
"Sure" means sure from the text. "Suspicion" means that it depends on something that I could not settle by reading.

## 1. The findings

| # | Severity | Rule | Place | In one line |
|---|---|---|---|---|
| 1 | wrong data | P3, 1.9 | `src/work.rs:35-43`, `src/world.rs:590-595` | A panic while the work is dropped is not reported. The damaged object is started again. |
| 2 | wrong data | S1, S4, S7 | `src/world.rs:258-265` | A failed component stays normal in the flow until the controller calls `stops`. |
| 3 | wrong data | C7, G5 | `src/side.rs:25-30`, `src/world.rs:813`, `:903` | A leaked side of a removed component reads and resizes the component that got its place. |
| 4 | hang or lost work | B2, S3 | `src/work.rs:97-103`, `src/side.rs:83` | A source that pushes in a tight loop in its own `run` never answers a reader that starts. |
| 5 | hang or lost work | promise of `src/lib.rs:37-39` | `src/work.rs:39-45` | After a poisoned lock no object and no event comes back. |
| 6 | hang or lost work | G6, UF2 | `src/world.rs:478-498`, `src/lib.rs:33` | `object_gone` before `built(true)` silently loses all data. The other order loses the new object. |
| 7 | hang or lost work (suspicion) | S3, choice 18 | `src/work.rs:214`, `src/side.rs:69-74` | One turn is too little in a line of small buffers. A healthy reader is lost. |
| 8 | breaks a promise | G9, S3 | `src/world.rs:251-254` | Two `Failed` events for one stop. A retry after the first can end the error of the second. |
| 9 | breaks a promise | G9 | `src/world.rs:505`, `:518-535` | `pauses` and then `runs` ends an error that no user has seen. |
| 10 | breaks a promise (suspicion) | B3, A10 | `src/work/load.rs:54-64` | The stream of a provider is read after the provider's `stop`. An early end is taken as whole data. |
| 11 | small | F2 | `flow/graph_flow.rs:295-300` | Model against model: `Stop` during a user's drain. |
| 12 | small | C8 | `src/shared.rs:55-68` | Graph Time never follows the clock of the system again after the start. |
| 13 | small | B4 | `src/world/load.rs:259`, `:281-289` | A record without a position can come twice when the source later gives positions. |
| 14 | small | C5 | `src/world.rs:622-631` | A record that is passed over still makes later records "late". |
| 15 | small | S7 | `src/world.rs:284-293` | The readers of a pushed-off component that drains are not woken until `rests`. |
| 16 | small | promise of `src/error.rs:10` | `src/world.rs:788-795` | A push can answer with an error after it was taken. |
| 17 | cost | C7 | `src/state.rs:71-76`, `:85-92` | The whole map is copied at `entries`, and at the first write after a snapshot, under the lock of the graph. |
| 18 | cost | C2 | `src/work/load.rs:125` | Each change of starting data is copied. |
| 19 | cost | C5 | `src/world.rs:135-146` | One pass over the graph for each millisecond while a join waits. |
| 20 | cost | C2 | `src/world.rs:184-196`, `:228-235` | Many wakes and takes of one lock for each record and reader. |
| 21 | weak test | B4 | `tests/start.rs:118-152` | The overlap that the test is for is never checked. |
| 22 | weak test | C2, C6 | `tests/author.rs:118-131` | No runner test looks at the second port of a push or a step. |
| 23 | weak test | S3 | `tests/line.rs:232-247` | The "tight loop" is not in the `run` of the source. |
| 24 | weak test | S5 | `tests/author.rs:176-199` | The damaged object is replaced by the test itself, and only a panic in a step is tried. |

Count: wrong data 3, hang or lost work 4 (1 is a suspicion), breaks a promise 3 (1 is a suspicion), weak test 4, cost 4, small 6.

## 2. Each finding with its run

### Wrong data

**1. A panic while the work is dropped is not reported. Sure.**
Call-sites 1.9 and P3: a damaged object is never started again. The comment at `src/work.rs:34` says "also in a drop".
`fails` returns `Ok` and tells nothing when the component has ceased or has already failed (`src/world.rs:591`).

- Run A. `email` is in the middle of a step. The controller calls `stops(email, Abort)`. `until(has_ceased)` ends first, and the step is dropped at its `await`. A guard inside the step panics in its `Drop`. `catch_unwind` has `Panicked`. `has_ceased` holds, so `fails` drops it. The controller gets only `WorkEnded`. It calls `stop`, and at the next start request it runs the damaged object.
- Run B. `email` loses its place at a push of `orders` (`failed` is set). Its step is dropped and panics. The controller knows only `LostItsPlace`. The user asks for a start, and the damaged object runs.

`WorkEnded` has no field that says that the object is damaged.

**2. A failed component stays normal in the flow until `stops`. Sure.**
`report_failure` sets `node.failed` and `run = None`. The flow is told nothing. `lib/spec/graph_flow.qnt` lets no data step come between a change of state and the flow that follows it.

- Run (a). `left` and `right` feed `joined`, with a window of 100 ms. The `run` of `left` returns an error at 10:00:00. The controller is in a slow hook of another component until 10:00:05. In these 5 s `right` pushes 50 records. `joined` sees `left` as a normal sender that has nothing, waits its window, and processes records of `right`. By S1 it finishes only what was logged before `left` ceased, and then waits. When `stops(left)` comes, the time at which `left` ceased is noted as 10:00:05.
- Run (b). `big-orders` fails. `email` starts from its inputs before `stops(big-orders)`. The flow says that `big-orders` can give its state, so `email` opens its streams and has a place in the buffer. `asks_of` gives nothing for a failed component (`src/world/load.rs:176`). `email` holds a load that nobody answers until `stops`.
- Run (c). `email` failed in a step, and `orders` calls `readers`. The answer can be `slow: true` with `activity: Failed` (`src/world.rs:884`, `:896`): `slow` comes from the flow and `activity` from the node. S4: only a reader that processes is called slow.

The length of the gap is up to the controller, and `event.rs` does not say that the time matters.

**3. A side outlives its component. Sure from the text. It needs a clone that an author leaked.**
A `Side` holds the number of a place, and `flow/graph.rs:265` gives a freed place to the next component. Only `push` checks the number of the run. `state`, `entries`, `position`, `readers`, `size` and `resize` do not.

- Run. The source `orders` gives a clone of `Outputs` to a thread that it does not end. `orders` is removed. `returns` is added and gets the same place. The thread calls `out.state().get("last")` and reads the state of `returns`. It calls `out.port("out").resize(10)`. The buffer of `returns` shrinks, and `email`, 50 records behind, is Failed with `LostItsPlace`.

A new object of the same component has the same fault: the old object's clone reads the state of the new one.

### Hang or lost work

**4. A source in a tight loop never answers a reader that starts. Sure about the starvation, a suspicion about how often it is met.**
`run`, `steps` and `answers` share one task. The `select!` is biased, and `run` is polled first. Each push calls `consume_budget`, so `run` gives up its poll only when the budget of the task is used up. `answers` then waits on `turn.changed()`, and in the locked tokio 1.54.1 that call needs budget (`src/sync/watch.rs:837`, `cooperative(..)`). It returns Pending although the wake is there. At the next poll `run` is first again.

- Run. The `run` of `orders` reads a file and pushes 1 million orders with no other wait. Its buffer has 1,000 places. `big-orders` starts from its inputs. It takes its place at the end of the buffer and asks for the state. `orders` pushes 1,000 more records, and `answers` never sees the ask. At push 1,001 the buffer is full. `give_a_turn` yields once, and only here `answers` has budget. The present state then has one turn to be loaded. `big-orders` is Failed with `LostItsPlace`. A user starts it again, and the same happens, until the file is at its end.

The same holds for `steps` of a model or a reaction whose own `run` is always ready.

**5. A poisoned lock: no object and no event. Sure.**
`src/lib.rs:37-39` promises that every object comes back exactly once, also after a panic. The comment at `src/work.rs:39-40` says "if it can". At line 45 `shared.world()` fails, the closure is dropped, and with it the object. No event is sent. `dispose` can never be called.
What can poison the lock: `StateStore::write`, `clear` and `snapshot` are code of the host, and they are called under the lock of the whole graph (`src/world.rs:223`, `:711`, `:789`, `src/world/load.rs:161`).

- Run. The host gives `email` a `StateStore` of its own. Its `write` panics once on a bad key. Each task of the graph ends without a word. The controller has called `stops(orders)`, or gets `Poisoned` from it, and waits for `WorkEnded` for ever.

**6. The place of `object_gone` in an exchange of the object. Sure. The code follows the models here. The trap is in the API.**
G6 and UF2 keep the data at an exchange, and an object after none begins again. So the controller must not say `object_gone` in an exchange that keeps the data. `built` says "had none always begins again" (`src/runner.rs:152-154`). The table in `src/lib.rs:33` says only "`dispose` returned: `object_gone`". Nothing says how to do an exchange.

- Run A. `big-orders` gets a new `token`, a setting that keeps the data. The controller follows the table: `stops`, `WorkEnded`, `stop`, `rests`, `dispose`, `object_gone`, then `built(true)` and `runs`. No call is refused. The state is cleared, the output has a new epoch, and `email` starts again completely.
- Run B. The controller builds the new object first: `built(true)`, then `dispose` of the old one, then `object_gone`. `object_gone` does not say which object. The runner forgets the new one, gives up its places and answers `Ok`. `runs` is then refused, and the data is gone.

The answer of the component to "what gets lost" is overruled in both runs, with no error. `built` could refuse `keeps_data = true` for a component that has no object.

**7. One turn is too little in a line of small buffers. Suspicion: it depends on the order of the scheduler.**
Choice 18 gives a reader one turn before a push that loses it. The reader itself may give up its turn in that time.

- Run. `orders` (buffer 1), `big-orders` (buffer 1), `email`. One thread. `orders` is about to push its next record and yields. `big-orders` runs its step and is about to push to `email`, whose buffer is full, so it yields too (`src/work.rs:214`), before its record is processed. `orders` may be polled next. It pushes, and `big-orders`, which was never slow, is Failed.
- A second way. Two clones of `Outputs` push at the same time. The check and the push take the lock separately (`src/side.rs:70`, `:85`). Both see one free place. The second one pushes a reader off with no turn given.

The test of the one turn (`tests/slow_reader.rs`, `s3_a_reader_that_only_needs_its_turn_is_not_lost`) has no line of buffers of one record.

### Breaks a promise

**8. Two `Failed` events for one stop. Sure that both come. The harm depends on the controller.**
`report` does not look at `node.failed` before it calls `report_failure`.

- Run. A step of `email` returns a retryable error: `Failed(Step)`. Before the controller calls `stops`, `orders` pushes at a full buffer: `Failed(LostItsPlace)`. The flow now has "failed for its error". A controller that keeps the first cause tries again by itself after `WorkEnded`. That `runs` is taken as the start request of a person (`flow/graph_flow.rs:258-267`). The error ends, and `email` starts again completely. S3 and G9: only a person may do that.

`event.rs` does not say that a second `Failed` can come, or that the later one counts. The runner cannot tell a retry of the graph from a start request, because `runs` has no argument for it.

**9. `pauses` takes a component that has failed. Sure from the text. It needs a controller that has not read its queue.**

- Run. `email` loses its place. `Failed` is in the queue. Before the controller reads it, it calls `pauses(email)` for a change of a setting. The call is accepted, and the lifecycle goes from Stopping to AtRest. `WorkEnded` comes, the change is applied, `resume` returns, and the controller calls `runs`. `failed` is cleared (`src/world.rs:505`), and the error ends as if a person had asked. `email` has lost its state, and nobody was asked.

**10. The stream of a provider outlives the work of the provider. Suspicion.**
The future of `provide` ends with a stream that is `'static`. The task of the reader reads the stream (`src/work/load.rs:54`). `WorkEnded` of the provider does not wait for it. For a sender the flow ends the load (A8). For a provider the flow knows nothing (A10).

- Run. `email` loads from the provider `old-orders`, 10,000 rows. The user stops `old-orders`. Its `stop` closes the database client. If the stream then ends, and does not give an error, `email` takes 4,000 rows as the whole starting data and goes on. No event says so.
- Beside it: only `next()` of the stream is inside `catch_unwind` (line 57). A panic in the `Drop` of the stream is taken as a panic of the reader, and the reader's healthy object is called damaged.

### Small

**11. Two models differ. I do not pick.** `graph_flow.rs:295` refuses `Stop` when the user's switch is already on its way to off, as `graph_flow.qnt` does. `mcg.qnt` (`canCommand`) allows `Stop` in a drain, and F2 has three commands. Run: the user drains `email`, and its step hangs at the mail service. The user asks for `Stop`. The answer is "the switch is there". The user can only stop the component.

**12. Graph Time.** It is the time at the start plus the time that tokio counted. Run: a laptop sleeps for 8 hours and tokio's clock stands still meanwhile, as it does on some systems. From then on a change without a time gets a Source Time that is 8 hours old, and the join of `left` (with times) and `right` (without) puts them in a wrong order. A correction of the system clock has the same effect. The first look after a long idle time is fine: with no join that waits there is no tick.

**13. Mixed positions.** `require_right_position` refuses a push without a position only after the source has given one. Run: `orders` pushes change 7 without a position after `email` took its place, and then change 8 with position 8. The present state of `orders` says `as_of(8)` and has both. `last_had_none` is false again, so the load is accepted. Change 7 has no position and is given to `email` a second time. The contract says that every push has a position, so the source is at fault. The check misses it.

**14. Late marks.** A record that `email` passes over (B4) goes through the join of the flow. Its Source Time counts for "late" there. Run: a passed-over record has time 10. The next live record has time 9. It is marked late, although `email` never saw a later one.

**15. Wakes.** `sent` wakes only the direct readers of the sender that pushed. When a component that is in a drain loses its place, its own readers are not woken before `rests`. `readers` calls `email` `Processing` in that time. No data is lost.

**16. A refused call that changed something.** `push` returns `Store` when `sent` fails, after the flow has the record and the state is written. `built` and `gone` do not take back all that they changed when `report` fails after the first step. I found no run that gets there.

Also: an `Outputs` that outlives the `Runner` still gets `Ok` from `push`, because the world and the number of the run are still there. The records go nowhere.

### Cost

**17. The state in memory.** `entries` calls `Arc::unwrap_or_clone` on a map that the store also holds, so it copies the map at each call. After a `snapshot` for a reader the next `write` copies the map in `make_mut`. That write is inside `finish` or `push`, under the lock of the graph. Run: `big-orders` keeps 1 million rows. `email` starts. The next step of `big-orders` stops every component of the graph while the map is copied. A failing load of `email` that a user repeats costs one copy each time. The values are shared, the keys are not.

**18. Starting data is copied.** `starting_step` has `&[Change]` and gives it to `Record::new`, so each change is cloned, although the runner owns the vector. C2 speaks of live records. The project rule says that a change is never copied.

**19. Ticks.** While one join waits, each millisecond since the last look is one `flow.tick()`, and each looks at every component. A look can be a second away, so up to about 1,000 passes come in a row under the lock. Run: 200 components, one `joined` with a window of 5 s, and little data: about 200,000 looks at a component each second.

**20. Wakes and locks for each record.** A push wakes the whole task of each reader, also of one that is stopped. For one record a reader takes the lock of the graph about 3 to 5 times (`until`, `next`, `answers`, the `until` of the step, `finish`). `settle` wakes every component of the graph, and it runs at every `hold` and at the end of every drain. A line of components that go in and out of waiting wakes the whole graph each time. `add` and `connect` build the graph of the flow anew, so building a graph of n components is a square of n.

I found no list that grows without a limit, except the queue of events. It is unbounded by design, and a `run` that ends with `SwitchedOff` adds one event for each turn of the switch.

### Weak tests

**21. `b4_a_reader_that_starts_while_data_flows_…`.** It is meant to have a start in the middle of 4,000 pushes. It leaves the loop when the pushes are finished, asserts no number of starts that overlapped, and asserts nowhere that a live record was among those that it checked. It looks at a prefix of at least 3 records, and all of them can be starting data. On a slow machine it can pass with one start and no overlap. It needs an assertion that some start got both starting data and a live record.

**22. The second port.** `c6_a_source_goes_on_from_the_state_…` pushes to `out` and to `lines`, and nobody reads `lines`. I found no runner test in which two OUT ports of one push or of one step are both checked.

**23. The tight loop.** `s3_a_source_in_a_tight_loop_leaves_room_for_its_readers` pushes from the task of the test, through a clone of `Outputs`. The task of `orders` is idle. So the test cannot see finding 4.

**24. The damaged object.** `s5_a_panic_damages_one_object_…` tries a panic in a step only. No panic in `run`, in `present_state`, in a hook that overlaps, or in a `Drop` is tried.

Also: `a_runner_that_is_dropped_drops_the_work` (`tests/life.rs:103`) throws away the answer of the push after the drop.

## 3. For each of the ten rules: would the tests catch the likely fault

"Not caught" is about the runner's tests. I read the tests of the flow core (`graph-flow/tests/flow`) only by name, and in one part. Some of these faults may be caught there for the flow, but not for the runner.

| Rule | The most likely wrong implementation | Caught? | A fault that I believe no runner test catches |
|---|---|---|---|
| C2 | a copy for each reader | yes, for live records (`c2_a_record_is_stored_once_…`) | starting data is copied (finding 18) |
| C5 | the join takes by arrival and not by time | yes | the order of one sender over two of its OUT ports |
| C6 | a failed step leaves its state or its records | yes | the record of the second port of a push or a step is lost |
| S1 | the reader goes on with the other sender after a stop | yes, for a stop | the same after a failure, before `stops` (finding 2) |
| S3 | the sender waits for the reader | yes | a healthy component in a line of buffers of 1 is lost (finding 7) |
| S5 | the failed record is skipped | yes | a panic at a drop is not told (finding 1) |
| B2 | the state and the place are of two moments | yes, by gates | the ask is starved by a busy `run` (finding 4) |
| B4 | one record twice or not at all at the join of state and stream | by gates yes, on threads only by luck | the position of the data is kept for each component and not for each connection (two senders of `joined`, both with `as_of`) |
| B5 | live records come before the load is done | yes | a reader is lost while it loads from a source that pushes in its own `run` |
| G9 | the graph starts it again by itself | yes, for the plain case | two `Failed` events, and `pauses` of a component in error (findings 8 and 9) |

## 4. The calls of the controller

| Call | The easy mistake | What happens |
|---|---|---|
| `stops(Abort)` after `Failed` | it is forgotten, or the controller thinks that its earlier `stops(Drain)` is enough | Hang. The work has ended and the drain can not end. `WorkEnded` never comes (`src/world.rs:562`). `event.rs:14-18` says so. |
| `stops` after `Failed` | it comes late | Silent wrong data in the readers (finding 2). |
| `built` / `object_gone` | the order in an exchange | Silent loss of data, or a refused start (finding 6). |
| `built(id, true)` | the component had no object | Silent. `true` is ignored. |
| `rests` | forgotten after `stop` | Error at the next `runs`. Good. Until then the flow has the component as Stopping. |
| `pauses` | for a component that has failed or is in a drain | Silent end of an error (finding 9). |
| `runs` | the graph's own retry of a component in error | Silent complete restart (finding 8). |
| `leaves`, then the same component again | `remove` is refused while it has a reader, and `add` is refused because it is there | The only way is `built` on the old node, with the old plan: ports, sizes, window, way to start and the user's switch. No text says this. With a new id, `connect` is refused until the reader has no object. |
| `add` with `Start::FromProvider` | the provider is added later | Error. Good. |
| `command` | the same command again | Error (`SwitchIsThere`). The controller must treat it as done. |
| The queue of events | the controller drops the receiver | Every object is lost at `WorkEnded`, with no word (`src/world.rs:165-168`). |

## 5. The promises of call-sites 1.1 to 1.9

| Promise | Kept? | Place |
|---|---|---|
| 1.1 `run` is dropped before a hook is called | yes | `src/work.rs:97-104`, `:44-45` |
| 1.1 a push never waits for a reader | yes, one turn (choice 18) | `src/side.rs:80-90` |
| 1.1 the state goes with the push, both or neither | yes | `src/world.rs:758-796` |
| 1.1 a push of nothing stores the state | yes | `src/world.rs:730`, `:789` |
| 1.1 `.and` for a second port, one step | yes in the text, no runner test | `src/world.rs:719-752` |
| 1.1 `SwitchedOff` ends `run`, and it is called again | yes | `src/work.rs:116-129` |
| 1.1 a return without an error stays Running | yes | `src/work.rs:127` |
| 1.1 `NotRunning`, `NoSuchPort`, `SecondPush` | yes | `src/world.rs:765-771`, `:733` |
| 1.1, 1.6 `DoesNotFit`, schema and transforms | not yet, and `lib.rs` says so | `src/side.rs:93-97` |
| 1.2 a step is whole or not at all | yes | `src/world.rs:679-715` |
| 1.2 the time of a record: of its change, else Graph Time | yes | `src/world.rs:773-775` |
| 1.3 the same record with the same id after a failure | yes | `src/world.rs:613-639` |
| 1.3 a reaction only says that it has delivered | yes | `src/work.rs:223-231` |
| 1.4 a provider is asked once for each IN port, with its labels | yes | `src/world/load.rs:135-171` |
| 1.4 a load comes whole or fails the reader | yes for an error, not for a stream that ends early (finding 10) | `src/work/load.rs:54-66` |
| 1.5 the present state and the place are of one moment | yes | `src/world/load.rs:99-132` |
| 1.5 a reader can start at any time | not beside a busy `run` (finding 4) | `src/work.rs:97-103` |
| 1.5 starting data in records of up to 100 changes, time 0 | yes | `src/work/load.rs:54`, `:124` |
| 1.5 an index store | not yet: an error | `src/side.rs:148` |
| 1.6 `as_of`: passes over what the data has, in error for what is missing | yes, except finding 13 | `src/world/load.rs:249-289` |
| 1.7 `readers`, `size`, `resize`, `would_lose_a_reader` | yes, but `slow` with `Failed` (finding 2c) | `src/world.rs:813-901` |
| 1.8 a notice through a port | not yet: `add` refuses it | `src/lib.rs`, "Not here yet" |
| 1.9 a hook and work never overlap | yes for the futures of the work, not for a stream that was given away (finding 10) | `src/work.rs:25-46` |
| 1.9 an object that panicked is never started again | no (finding 1) | `src/world.rs:590-595` |
| 1.9 every object comes back | no after a poisoned lock (finding 5) | `src/work.rs:45` |

Looked at for faults, and none found: lost wakes (`borrow_and_update` before each look), the ticket when a step is dropped, a late answer to a load that was given up, the first look of the clock after idle, `WorkEnded` before all futures are gone, a lock over an `await`.

## 6. What I did not read

- `graph-flow/tests/flow`: only the names of the tests in `rules.rs`, `states.rs` and `changes.rs`, and `states.rs:737-860`. Not `actions`, `joint_run`, `model_run`, `replay`.
- `graph-flow/src/graph.rs:1-99`, the end of `action.rs`, `graph-flow/src/lib.rs`.
- `mcg.qnt` after about line 740, `graph_flow.qnt` after about line 400, `unit_flow.qnt` except its text on UF2 and the start of its definitions, `lcg.qnt`.
- The contract: `component.rs`, `build.rs`, `settings.rs`, `support.rs`, `testing.rs`, and parts of `ports.rs` and `error.rs`.
- The crate of the scripted components, except names. So a test that does more inside a script than its text shows would be missed.
- `tests/main.rs`.
