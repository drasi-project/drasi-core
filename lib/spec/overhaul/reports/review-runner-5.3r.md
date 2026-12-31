# Second review of `drasi-graph-runner`, after the repairs

Places are in the frozen copy `.overhaul/review/runner-5.3r/`. `src/` is `graph-runner/src/`, `tests/` is
`graph-runner/tests/runner/`, `flow/` is `graph-flow/src/`, `contract/` is `components/contracts/src/contract/`.
I read only. No build and no test ran, so every finding is from the text.

## a. Findings

| No. | Severity | Place | In one line |
|---|---|---|---|
| 1 | wrong data | `src/world/load.rs:307-336` | A load that was given up can still write its position into the new load and the new log. |
| 2 | wrong data | `src/state.rs:86-91`, `src/work.rs:361-363` | A state store that panics after a part of its writes: without an index the component goes on with that state. |
| 3 | wrong data | `src/world.rs:868-874` | A notice is not marked as a notice, so `record.is_notice()` is false in the graph and true in the kit. |
| 4 | breaks a promise | `src/world/load.rs:327-332`, `src/world.rs:660-666` | A place lost at the load can be started again by the graph, not only by a person. |
| 5 | breaks a promise | `src/world.rs:789-792`, `src/session.rs:66-75` | `WorkEnded` can come while the index store still begins a session. |
| 6 | breaks a promise | `src/world/load.rs:206`, `src/world.rs:433-447` | Host code is dropped under the graph's lock. A panic there ends the whole graph. |
| 7 | hang or lost work | `flow/world.rs:733-742`, `flow/graph_flow.rs:549-551` | A drain that loses its place ends as a clean drain. No event says that records are lost. |
| 8 | hard to use | `src/runner.rs:352-360` | The drop of the runner cannot be waited for, and stores are written after it. |
| 9 | hard to use | `src/runner.rs:205`, `:223`, `src/world.rs:609` | The object is not tied to its number: a damaged or wrong object is accepted after `built`. |
| 10 | hard to use | `src/error.rs:108-113` | Usual mistakes of a controller come as `Flow(..)`, of a crate that the runner does not re-export. |
| 11 | hard to use | `src/world.rs:637-643` | The page has no way to end a graph and keep its state. Step 9 erases it. |
| 12 | hard to use | `src/world/commit.rs:96-117` | A call taken during a commit says Ok, and nothing shows that it is not done yet. |
| 13 | weak test | see b | The faults 1 to 8 have no test, and some tests cannot fail for what their name says. |
| 14 | cost | `src/shared.rs:55-66` | The host's clock runs under the lock at every look. |
| 15 | cost | `src/world.rs:856-867` | All records that the starting data covers are passed over in one hold of the lock. |
| 16 | cost | `src/work.rs`, `src/side.rs` | About 8 locks for one step and 3 for one push. |
| 17 | cost | `src/shared.rs:62` | Still one pass over all components in each millisecond in which anybody looks. |
| 18 | cost | `src/world.rs:194-197`, `:902-905` | One wake a second for each component with a far notice or a window. |
| 19 | small | `src/world/load.rs:275` | A wrong position is `PushError::Store`. The contract has `PushError::WrongPosition`. |
| 20 | small | `src/world/load.rs:214-223` | A stop of a provider, also with a drain, makes its reader fail. |
| 21 | small | `src/work.rs:71-82` | After a poisoned lock no `SettingsChanged` comes, and a second `Failed` can. |
| 22 | small | `src/work.rs:361` | `Torn` after a step of starting data asks for a new object that is not needed. |
| 23 | small | `src/world/commit.rs:81-93`, `src/work.rs:357-366` | An early `?` would leave `commits` set, or lose the put-off list. |
| 24 | small | `src/work.rs:74-82` | The component is free before its `WorkEnded` is sent. |
| 25 | leftover | `src/world.rs:257`, `src/shared.rs:70` | `tell` is there twice, and two more. |

Count: wrong data 3, hang or lost work 1, breaks a promise 3, hard to use 5, weak test 1, cost 5, small 6, leftover 1.

## b. The findings

### 1. A load that was given up writes into the new one (wrong data)

Sure from the text. It needs a runtime with several threads, and the window is a few lines.

`src/work/load.rs:114-118` takes the lock and calls this. It does not give the number of the load:

```rust
let world = self.shared.world();
let mut world = world.map_err(|error| Failure::Runner(error.into()))?;
world.data_stands_at(self.at, &part, position)?;
```

`src/world/load.rs:307` does not ask if this is still the load. It writes twice:

```rust
    log.has_positions = Some(true);
}
if part.log_end.is_some_and(|end| end > position) {
    return Err(Failure::LostItsPlace(..));
}
reader.has_up_to.insert(part.connection, position);
```

The other calls of a load do ask (`loads(at, number)`, `src/world/load.rs:294`).

1. `email` is in load 1. It has the answer of `orders`, at position 50, and is about to take the lock.
2. On another thread the controller stops `orders`, says `built(orders, false)` and `runs`. The logs of `orders`
   are new (`numbers_anew`), and `has_positions` is None.
3. `settle` begins load 2 of `email` and empties `has_up_to`.
4. The task of `email` gets the lock for load 1. It sets `has_positions = Some(true)` on the new log and
   `has_up_to = 50`.

What follows:

- The new `orders` pushes without positions: every push is refused ("needs its position"), until it begins again.
- The new `orders` pushes with positions from 1, and its present state has none: `email` passes over the records
  up to 50 and never sees them.
- When load 1 has an old `log_end` after its position, a healthy reader fails with `LostItsPlace`. `load()` hides
  only `StartingData` of a load that was given up (`src/work/load.rs:99-100`).

### 2. A state store that panics half-way (wrong data)

Sure from the text. It needs a store of the host that panics after some of its writes.

`src/event.rs:111` says of this failure: "The state store panicked, so what it has is not known."
`write` turns the panic into an error (`src/state.rs:86-91`). Only the piece with an index session marks the
component (`src/work.rs:361`):

```rust
if let Err(Failure::State(_)) = &taken {
    world.is_torn(at).map_err(flow)?;
}
```

Without an index, the path at `src/work.rs:339-346` returns before that. `push` does not mark it either
(`src/world.rs:1050-1055`).

1. `big-orders` counts in its state and has no index. A step writes `count` and `last`.
2. The store writes `count` and panics at `last`. The record is not taken. `Failed` comes.
3. A retry is not offered, but a person starts it. `runs` is accepted, because `torn` is false.
4. The same record comes again. `count` has it twice.

It is the same for a source that writes with a push. `src/lib.rs:62-63` tells the controller that a new object
"can keep the data, because the graph has only whole steps". That is not so here.

`clear` has the same hole. A `clear` that panics half-way refuses `built(false)` and `leaves`, and
the old object can then run on a state that is half empty.

The test store always panics before it writes (`tests/store.rs:64-72`), so no test sees this.

### 3. A notice is not marked (wrong data)

Sure from the text. The contract changed at the same time, so this can be an order of work. A grep shows that the
live crate marks it now; I did not review that change.

`src/world.rs:871-874`:

```rust
let record = Record::new(stored.id.clone(), port, stored.changes.clone(), time);
let record = self.with_schema(record, next.connection);
let record = if next.late { record.late() } else { record };
return Ok(Next::Step(next.ticket, record));
```

Nothing calls `Record::notice()`. The kit does. A component with `if record.is_notice() { .. } else { count an
order }` passes in the kit. In the graph it counts each notice as an order. No runner test asks `is_notice()`.

### 4. A place that was lost at the load (breaks a promise)

Sure from the text. This is the open half of finding 8.

The runner itself finds this loss (`src/world/load.rs:327-332`). The flow does not know it. So both parts of this
guard are false (`src/world.rs:660-662`):

```rust
let was_told = self.flow.joint(at)?.failed_for_its_error;
if by == StartedBy::Graph && was_told && self.flow.is_in_error(at)? {
```

1. `orders` has pushed 1 to 3. Its present state stands at 2. `email` starts, and `Failed(LostItsPlace)` comes.
2. The controller calls `stop`, `rests`, `start`, and `runs(email, Graph)`.
3. It is accepted. `src/lib.rs`, step 7, and the doc of the failure ("The graph does not try again by itself",
   `src/event.rs:116`) say that only a person ends it.

`flow_of` shows Stopped and not Failed, so a controller that asks later has no trace of the error.
A controller that looks at `is_retryable` is safe, because that says no. `tests/start.rs:588-610` starts again as a
person only.

### 5. `WorkEnded` before the index store has answered (breaks a promise)

Sure from the text. The harm is a suspicion.

`src/lib.rs:228` says that `WorkEnded` "comes only when the store has answered". That line is about the commit, and
the page says nothing of a `begin`. `src/lib.rs:18-19` says that every future of the work is dropped by then.
`may_leave` looks at a commit only:

```rust
Ok(node.leaving && !node.commits && self.has_ceased(at)?)
```

A begin that is cut goes on in a task of its own (`src/session.rs:66-75`, `:22-34`).

1. A step of `big-orders` begins its session. The store is slow.
2. The controller calls `stops(Abort)`. The step is dropped, and `WorkEnded` comes at once.
3. The controller calls `stop`, `dispose`, `leaves`, and erases or closes the index store, which is its own work.
4. The store answers the begin. The task then rolls back, on a store that is erased, closed or in use by a new runner.

Inside one runner the next session waits for it (`Sessions.turn`), so a restart is safe. `tests/index.rs:657` pins
that case: the object is back while `begin` hangs. The page and the code must say the same thing.

### 6. Host code that is dropped under the lock (breaks a promise)

Sure from the text. This is the open part of findings 5 and 17.

```rust
giver.asks.retain(|ask| !ask.answer.is_closed());   // src/world/load.rs:206
```

An ask of a present state has a snapshot of the state store. A reader that gave up its load leaves a closed ask.
The next ask drops the snapshot here, under the lock. `Runner::add` (`src/runner.rs:146`) is the same: a plan that
is refused is dropped inside `World::add` with its state store and its index, while the guard lives.

1. The host's snapshot or store has a `Drop` that panics.
2. The lock is poisoned, and the whole graph ends. For the store that panics in a call, this was repaired.

Without a panic, a large snapshot is freed while every component waits. `thrown_away` (`src/world.rs:191`) is made
for this and is not used at these two places.

### 7. A drain that loses its place looks like a clean drain (hang or lost work)

Sure from the text. The flow ends the drain of a component that lost its place (`flow/world.rs:733-742`):

```rust
if state.switch == Switch::Draining && (state.phase != Phase::Ready || lost || state.held) {
    state.switch = Switch::Off;
```

The list of readers to report has only Running ones (`flow/graph_flow.rs:549`):

```rust
let runs = |joint: &Joint| joint.lifecycle == Lifecycle::Running;
```

For a stopping one, `sent` only wakes its readers (`src/world.rs:408-415`).

1. `email` has 10 records waiting. The controller calls `stops(email, Drain)`.
2. `big-orders` still sends. The buffer is full, and `email` is pushed off.
3. The drain ends. The controller gets `WorkEnded`, with no `Failed` and no `damage`.
4. It reports a complete drain. The records are lost. The first word of it is the `Failed` of the next start,
   which may be days later. When the component leaves the graph, that word never comes.

The page says of `stops`: "A drain can still fail: `Failed` before it." So a controller takes silence as success.
S7 lets the switch go off. It does not ask for silence. `tests/failure.rs:344` makes this case and looks at no
event. If the owner wants no `Failed` here, `WorkEnded` needs a word for it.

### 8. The end of the runner (hard to use)

That it cannot be waited for is sure. The harm is a suspicion.

`Drop for Runner` sets the works to None and calls `abort()`. Nothing says when the tasks are gone. A commit piece
that has begun goes on in its own task (`src/work.rs:355`). After the commit it calls `finish`, which does not look
at `node.work`, and writes the state store.

1. The host drops the runner while the index store commits.
2. It opens a new runner on the same stores and reads the state.
3. The old piece writes its state after that. The new runner has the index with the step and a state without it.

The doc says only that the work "is dropped too" (`src/runner.rs:97`). `tests/life.rs:104` has no index store.

### 9. The object and its number (hard to use)

Sure from the text. This is what is left of findings 1 and 6.

`built(&id, keeps_data) -> ObjectNumber` and `runs(&id, object, by)` have no link. `built` ends the damage:

```rust
node.damaged = false;                       // src/world.rs:609
```

1. `WorkEnded { damage: Some(..) }`. The controller builds a new object and calls `built(email, true)`.
2. By mistake it passes the old object from its map to `runs`. That is accepted.
3. A damaged object works. `src/event.rs` says "the runner never takes it again".

An exchange has the same trap: the staged object or the old one, both are taken. If `runs` took the number too, it
could refuse only a wrong number, not a wrong object. If `built` took the object and gave back a thing that only
`runs` takes, the mistake could not be written.

### 10. Errors without a name (hard to use)

Sure from the text.

`RunnerError::Flow(FlowError)` and `Graph(GraphError)` are in the public type. `src/lib.rs:283` re-exports only
`Command, Doing, Switch`. So a controller needs a second crate to tell these apart:

- "A switch that is there already, which the controller takes as done": `Flow(Refused { SwitchIsThere })`.
- A missing `built` (`tests/life.rs:101` accepts any `Flow(_)`).
- A missing `rests` after a stop. It has the same variant as a missing `built`.
- A connection that is there twice, or a cycle.

The two missing calls are the most likely mistakes in the wiring. The answer names neither.

### 11. No way to end a graph and keep its data (hard to use)

Sure from the text. The page has one way out, step 9, which ends with `leaves`. That empties the state store (`must_empty`,
`src/world.rs:637-643`). `built(false)` empties it too. A host that goes down and wants its persisted state must
stop at `object_gone`, or stop calling and drop the runner. No line says so. An engineer who follows step 9 for a
shutdown erases the state.

### 12. Calls during a commit (hard to use)

Sure from the text. `puts_off` keeps the call and answers Ok. Until the store answers:

- `flow_of` shows the switch as it was, right after `command(Stop)` said Ok.
- A `pauses` that was accepted can be followed by `Failed`, when the component is pushed off during the commit. The
  table of the page gives only `WorkEnded` as the answer of `pauses`.
- An abort has no end when the commit of the store hangs. That is documented. Nothing says which component waits
  for its store.

### 13. Tests (weak test)

- `tests/index.rs:782`, the run with several threads, throws away the number of steps that were cut. It passes when
  none is cut.
- `tests/busy.rs:33` places its start by three counted yields. It asserts that the start fell inside, so it fails
  and does not lie, but a new `await` breaks it.
- `tests/start.rs:588` starts again as a person only (finding 4). `tests/failure.rs:344` looks at no event (7).
- `tests/start.rs:624-641` and `tests/fit.rs:159-161` compare the text of a refused position, so finding 19 passes.
- `tests/store.rs:64-72` panics only before a write (2).
- `tests/slow_reader.rs:86` has no line in which every buffer has one record.
- `src/runner/tests.rs` poisons the lock with no commit, no settings and no notice in progress.

The likely wrong fix, and if a test would catch it:

| Repair | Likely wrong fix | Caught |
|---|---|---|
| damage in a drop | catch the panic and forget the mark | yes, `failure.rs`, `object.rs` |
| `built` before `runs` | keep the old order | yes, `life.rs` |
| turns for the pushes | a yield only at the end of `run` | yes, `busy.rs` |
| no start by the graph | look at the flag of the flow only | no: that is finding 4 |
| uncut commit | leave `begin` out | half: `index.rs:657` accepts it |
| panic of the store | mark it only with an index | no: that is finding 2 |
| a load that was given up | check the end of the load only | no: that is finding 1 |

### 14 to 18. Cost

All are sure from the text. I measured nothing.

- **14.** `Shared::world()` calls `self.now()` with the lock held, and so does the push (`src/side.rs:124`). A slow
  clock of the host stops all components. The state store's `write`, `snapshot` and `clear` run there too. Both are
  documented.
- **15.** `next` goes round its loop for every record that the reader has already, without giving the lock back. It
  is as long as the buffer.
- **16.** A push takes the lock for its check, for `give_a_turn` and for itself. A step takes it for new settings,
  `next`, `until` (twice), `sessions_of`, each push, `give_a_turn` and `end_step`. Each wake of a component wakes 3
  or 4 waits, and each takes the lock, also in the middle of a step.
- **17.** `tick_by` replaced one tick at a time. One pass over all components is left for each millisecond, also
  when no window is set. It is cheap and allocates only when a join waits.
- **18.** `LONGEST_WAIT` is one second. A notice that is due in a week wakes its component 600 000 times. It is
  needed because the clock outside can run ahead.

### 19 to 24. Small

- **19.** Sure. `PushError::Store(Error::permanent(..))` for a wrong position. The contract says that the graph
  refuses such a push with `PushError::WrongPosition` (`contract/flow.rs:92`), and the kit does so
  (`contract/testing.rs:268`). A source that matches on it works in the kit only.
- **20.** Sure. A provider is a source in the flow, so its drain ends at once (`flow/world.rs:659-664`). Its reader
  fails with "the work of the provider ended before its data did". A "stop all with a drain" makes a `Failed` of
  `email` when `history` is stopped during the load. The page says that the load fails, but not for a drain.
  A provider whose switch goes off still gives on a stream that it has begun: `asks_of` looks at new asks only.
- **21.** Sure. `work_ended` is skipped when the lock is poisoned, so `SettingsChanged` never comes, though
  `src/event.rs:52` calls it the answer to one call. `src/work.rs:62` says itself that nobody knows what was told.
- **22.** Sure. The next load empties the index and the state by itself, yet `runs` answers `Torn`.
- **23.** I found no run that reaches it. `commit_ended` leaves at the first error, without the rest of the put-off
  list and without `settle`. In the uncut piece `locked(&shared)?` and `is_torn(at)?` come before `commit_ended`,
  and then `commits` stays true and `WorkEnded` never comes. `drop(world.fails(at, failure))`
  (`src/work.rs:61`) hides every error, and its comment names one.
- **24.** Suspicion. `work_ended` lets go of the lock, and `WorkEnded` is sent after that. A controller on another
  thread with a staged object could call `built` and `runs` in between. An event of the new work can then come
  before the `WorkEnded` of the old one. A controller that waits for the event is safe.

### 25. Leftovers

- `World::tell` and `Shared::tell` are the same function.
- The `Taken` that `Work::step` returns is used by nobody.
- `DoesNotWork` says "has no work to end". `settings_changed` gives it too, and that ends nothing.

## The controller of ten lines

`orders`, `big-orders` and `email`; `big-orders` fails at a step, a person starts it, all stop with a drain.

```
for c in [orders, big_orders, email] { runner.add(plan(c))? }
runner.connect(big_orders.in, orders.out)?; runner.connect(email.in, big_orders.out)?;
for c in all { obj[c] = build(runner.graph_side(c)?); nr[c] = runner.built(c, false)?; }
for c in all { obj[c].start().await?; runner.runs(c, obj.take(c), Person)?; }
loop { match events.next().await {
  Failed { c, .. }          => {}                                    // the runner has stopped it
  WorkEnded { c, object, .. } => { object.stop(mode[c]).await; runner.rests(c)?; obj[c] = object; }
}}
person starts c:  obj[c].start().await?; runner.runs(c, obj.take(c), Person)?;
stop all: for c in [orders, big_orders, email] { runner.stops(c, Drain)?; wait WorkEnded; stop; rests }
```

Where an engineer goes wrong, the most likely first:

1. He forgets `rests` after a failure, because he made no call to stop. The next `runs` says `Flow(..)` (10).
2. He takes `WorkEnded` of a drain as "all records are done" (7).
3. He passes the damaged object after `built(true)` (9).
4. He uses step 9 at a shutdown and erases the state (11).
5. `WorkEnded` does not say if it ends a stop, a pause or a failure. The controller must keep that itself to choose
   between `stop` and `pause`, and between the two stop modes. A `Failed` that comes after `pauses` changes it.
6. He stops `email` first. Then `big-orders` and `orders` push for nobody. The page gives no order for "all".
7. `email` was pushed off while it was stopped. The person starts it, and the answer is `Failed`. He must start it
   again. The page says so in step 7, under "A retry", where a person's start is not looked for.

## c. The first review

| No. | State | Where |
|---|---|---|
| 1 | closed | Every drop of the work is inside `catch_unwind`, and `WorkEnded` has the damage (`src/work.rs:50-82`). See 9. |
| 2 | closed | The one exception, a failure during a commit, is documented (`src/event.rs`, `Failed`). |
| 3 | half closed | The calls of a work's side are checked. Open: an `IndexHandle` that was handed out is not guarded (`src/side.rs:197-201`). The side of `graph_side` serves an old object as long as the component is there, which is documented. |
| 4 | closed | `in_turns` (`src/work.rs:407-430`) and `give_a_turn` (`src/side.rs:97-103`). `busy.rs` tests it. |
| 5 | half closed | The objects come back. Open: drops of host code under the lock (6), and the settings answers (21). |
| 6 | closed | The order of the calls is checked. Which object it is, is not (9). |
| 7 | closed as ruled | By the page only. |
| 8 | half closed | Open: a place lost at the load (4). |
| 9 | closed | `src/world.rs:703-712`; `failure.rs:291`, `:323`. |
| 10 | closed | The provider's own work reads the stream. It has a new effect (20). |
| 13 | half closed | Pushes and data decide the log. Open: a load that was given up can set it (1). |
| 15 | closed | For the direct readers (`src/world.rs:410-415`). |
| 16 | closed | For a push, nothing after the write is refused. |
| 17 | half closed | `MemoryState` frees outside the lock. Open: closed asks and refused plans (6). |
| 18 | closed | A record of starting data moves its changes (`src/work/load.rs:137-146`). |
| 19 | closed | One call for all ticks. What is left is 17. |

## d. Waits and locks

### Waits

`turn` is the `watch` of one component. `settle` sends it to all components; `wake_readers`, `settings_changed` and
`ask_for` send it to some.

| Wait | Place | What wakes it |
|---|---|---|
| work has ceased | `src/work.rs:136` | `turn` |
| the object may leave | `src/work.rs:72` | `turn`, sent by `commit_ended` too; or a poisoned lock |
| switched on again, before `run` is called again | `src/work.rs:167` | `turn` |
| the step's record is gone | `src/work.rs:265` | `turn` |
| the load is given up | `src/work/load.rs:95` | `turn` |
| the next record | `steps` in `src/work.rs` | `turn`, or the end of a window or a notice, at most 1 s |
| the answers of a giver | `answers` in `src/work.rs` | `turn`, or an answer that is ready |
| a poisoned lock | `src/shared.rs`, `is_broken` | the guard, when it is dropped after a panic |
| the answer for a load | `answer_to` in `src/work/load.rs` | the answer. When it is closed, a provider is asked again; for a sender it waits until the load is given up |
| room in the channel of a provider | `gives_on`, `src/work/load.rs:71` | the reader takes a piece, or it is closed |
| the turn of an index session | `src/session.rs:70` | the end of the session before |
| the store's `begin` and `commit` | `src/session.rs` | the store. No limit of time |
| after `run` returned | `src/work.rs` | nothing; it ends with the work |

Each wait subscribes, or marks the value as seen, before it looks. I found no lost wake.
Two waits can last for ever, and no event says so: a reader whose provider never runs (`flow_of` shows only
`Loads`), and a commit of a store that hangs.

### Locks

| Lock | Guards | What runs under it |
|---|---|---|
| `Shared.world`, `std` mutex | the flow, all components, the put-off lists | the flow core; the host's state store (its panics are caught) and clock; the drops of finding 6 |
| `MemoryState.values`, `std` mutex | the values of one component | the change of a map |
| `Runner.tasks`, `std` mutex | the abort handles | the insert, and `abort()`; never with `world` |
| `Sessions.turn`, `tokio` mutex | the one session of an index store | the session, over `await`s, on purpose |
| inside `watch`, `mpsc`, `oneshot` | their own | nothing of ours |

The order is `world`, then `values`. `Sessions.turn` is taken without `world`; `world` is taken inside it, at the end of
a commit. No path takes them the other way, so I see no cycle. No `std` lock is held over an `await`.

Checked, no fault found: a lost place or a restart of a sender during a commit; the order of the put-off list;
notices over a stop, a failure, a restart and a load; the time of each change; a step through two ports.

## e. What I did not read

- `graph-flow/src/action.rs`, the first 90 lines of `graph.rs`, the first 99 of `world.rs`, and `graph-flow/tests`
  (only a search for `tick_by`).
- In the contract: `data`, `support`, `outside`, `settings`, `secret`, `time`, `mod`, `fit`; `testing` and `ports`
  in part.
- `tests/line.rs:1-99`, `tests/join.rs:1-19`, `tests/main.rs`, and the crate of the scripted components.
- Choices 1 to 12, 20 and 25, and the `.qnt` models. I compared the code with the rules page, not with the models.
- The live crates, but for one search about finding 3.
