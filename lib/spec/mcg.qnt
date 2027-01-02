// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// The mcg: the memory-based computation graph. How change data flows between
// the components of one graph when the graph logs none of it.
//
// This model states a design. It was written from the rules below, and not
// from what DrasiLib does today: DrasiLib differs from it (see "Where
// DrasiLib differs today"). `lcg.qnt` states the same design for a graph that
// logs its data. The rules of a component are the same in both, so that part
// of the model is the same text in both files: the shared part, between two
// marked lines.
//
// The words. The rules have their own words, and the model keeps them. A
// sender is the producer of a connection, and a reader is its subscriber. A
// record is one change as a component sends it. The buffer of an OUT port
// holds the records that its readers have not processed. To load is to take
// starting data, which the code calls a bootstrap.
//
// The example: `orders` is a source. `big-orders` and `rush-orders` read
// `orders`, and `all-orders` reads both. `audit` is another reader of
// `orders`. `email` reads `big-orders`. `left` and `right` are two sources
// that feed `joined`.
//
// The rules. C is for a component, S for a component that stops, fails or
// waits, B for how a component starts, F for the switch and M for the memory
// graph. A rule that begins with A completes the rules that it names. The
// comment of each check names, in brackets, the rules that the check tests.
// - C1. Ports. A component has IN ports and OUT ports. An IN port subscribes
//   to one OUT port. An OUT port can have many subscribers. The same rules
//   hold between any two components.
// - C2. The buffer of an OUT port. A component pushes a record onto the
//   buffer of an OUT port. Nothing asks a component for its next record. The
//   record is stored once, and each reader has its own position in the
//   buffer. A record leaves the buffer when every reader is past it.
// - C3. What an OUT port carries. An OUT port can have a schema and a chain
//   of transforms. The component creates the data, the transforms run, and
//   the result is checked against the schema. Every reader of the port gets
//   the record in that form. A record that does not match does not go onto
//   the buffer. The component gets the error at once, and must fail or send
//   the record in the right form.
// - C4. An IN port can have a chain of transforms for the records that come
//   in.
// - C5. The join. Every component has a join, which the system provides. It
//   takes the next record from across the IN ports and puts it into one
//   inside buffer. It keeps the order of each sender. When another sender
//   lags, a record waits at most one window, which can be set, counted from
//   when it arrived. `left` is quiet and the window is 200 milliseconds: each
//   record of `right` reaches `joined` 200 milliseconds after it arrived,
//   however many there are. When `joined` itself did not work in that time,
//   the window counts from when it works again. So `left`, which comes back
//   with it, has one window to give its first record. A record that comes
//   after its place in the time order has passed is still delivered, marked
//   late and counted. The component processes strictly from the inside
//   buffer.
// - C6. One step. A component reads one record, changes its state and sends
//   to its OUT ports, all as one transaction. For each record in, it sends
//   zero or one record to each OUT port, by its own logic.
// - C7. Stores. A component can use a state store and an index store, or
//   none.
// - C8. Two times. Source Time is the time in a change. Graph Time is the
//   current time.
// - C9. The id of a record is a chain of (component, port, epoch, sequence
//   number), one link for each record back to the source change.
// - C10. Delayed work of a query. The part of a query that delays a record
//   keeps its entries in the query's own store. When an entry is due it sends
//   a due notice to the query through a port.
// - S1. The single rule. When a component stops, fails or waits, the graph
//   tells its readers the Graph Time at which it ceased processing. Each of
//   those readers processes every available record that was logged before
//   that Graph Time. It then puts its position in each input buffer back to
//   the record it must process next, drops its inside buffer, and waits. The
//   same now happens to its own readers. (Added by Claude on 2026-12-31, for
//   the owner's review: a sender that leaves the graph for good holds nobody
//   back, and neither does a reader of it that has stopped because of that.
//   Nothing more comes from it until it begins again. See G5.)
// - S2. Working again. A component works again only when all its IN ports
//   show normal operation.
// - S3. A sender never waits for a reader. At a full buffer the oldest record
//   goes. A reader that was not past it has lost its place. That reader is in
//   error: the error says that it was too slow to keep up with its inputs,
//   and the graph shows which input caused it. The graph never starts it
//   again by itself. A person starts it, and it then starts completely (B6).
//   Its readers wait, by S1. This is the same for every reader: one that is
//   slow, one that waits under S1, one that is stopped or has failed, and one
//   that still loads. In a logged graph a sender can wait for `disk` (L6).
//   That is no wait for a reader.
// - S4. The graph identifies slow readers. It has logic for this. It can
//   compare the processing rate of a sender with the rates of its readers,
//   and it can find the readers whose positions stay toward the end of a
//   buffer. It uses what each reader is doing (S7), so a reader that only
//   waits is not called slow. An operator can give a slow reader a source of
//   its own.
// - S5. Coming back after a failure. A component that fails keeps its state
//   and its position. When it comes back it goes on from where it was. If its
//   sender has pushed it off the buffer in the meantime, it is in error under
//   S3. The same holds for a component that the user stops and starts again.
// - S6. When the rule applies. The single rule (S1) applies to a component in
//   two cases: the component is not Running, in the words of the plumbing, or
//   it waits because of the rules of the data flow.
// - S7. What a sender can know. At run time a component can find out, for
//   each reader of each of its OUT ports, where the reader is in the buffer,
//   how many records a second it processes, and what it is doing: it
//   processes, it loads, it waits for another sender, or it is stopped or has
//   failed. A developer can use this, for example to slow the component down.
// - S8. The size of a buffer. A component can make the buffer of any of its
//   OUT ports larger or smaller at any time. A buffer never holds more than
//   its size. When a reduce leaves it over its size, the oldest records go,
//   as at a push (S3): a reader that was not past them has lost its place and
//   is in error.
// - S9. A check before a push. When a component pushes a record, it can check
//   whether the push would make a reader lose its place. It can then make the
//   buffer larger first.
// - B1. No bootstrap. The component starts empty and processes what its
//   inputs send from then on.
// - B2. From its inputs (the default). The component asks each sender for its
//   current state. The sender provides a stream, and the component pulls from
//   it. The streams go through the transforms of the IN ports, as if they
//   came through the port, and are processed in order. A record of starting
//   data has the Source Time of the real change if that is known, and
//   otherwise Source Time 0, so that a new record always updates it.
// - B3. From a bootstrap provider that the user names. The component pulls a
//   stream from the provider. The user is responsible for the data, and it is
//   not transformed. The component is ready to be sent data only after this.
// - B4. Where the stream of B2 ends. The stream ends with the state. It gives
//   the position in the sender's buffer that matches the state. The changes
//   from there come the normal way.
// - B5. A reader that is still loading under B2 keeps its position in the
//   sender's buffer. The sender does not wait for it (S3).
// - B6. A complete restart. The component throws away all its state and
//   starts again by its way, from all its inputs.
// - B7. A complete restart goes on down the graph. When a component restarts
//   completely, it begins its output again. Each of its readers restarts
//   completely too, by its own way.
// - F1. Plumbing and flow are separate. Building and connecting a component
//   is one thing. Whether data flows through it is a switch. Data flows
//   through a component only when it is Running and its switch is on.
// - F2. Three commands set the switch: start, stop and drain-then-stop. A
//   drain processes what was waiting when it was asked for, and then the
//   switch is off. A stop is valid during a drain: it ends the drain at once,
//   the component gives back what it read and has not processed, and the
//   switch is off.
// - F3. No retry at a port. A push by a component whose switch is off is
//   refused with the reason. The port keeps nothing and tries nothing again.
// - M1. The memory graph (mcg) logs none of the data that flows. After a
//   restart of the process every component starts again by its way (B1 to
//   B3). A component can still use a persisted state store.
// - A1, for S1. The Graph Time of a record is the Graph Time at which it was
//   pushed onto its buffer.
// - A2, for C2 and S1. "Past it" means processed. A record that the join has
//   read into the inside buffer stays in the sender's buffer until the
//   component has processed it. So the position can be put back.
// - A3, for S3 and B2. A reader that has not started yet has no position, and
//   nothing is kept for it. When it starts, it loads the state as it is then.
// - A6, for B7. The buffers of the component's OUT ports begin again with a
//   new epoch. That is how each of its readers knows that it must restart
//   completely. Such a reader is not in error under S3: no push moved it off
//   a buffer.
// - A7, for B2. A sender can give its state when it has its own starting
//   data, has not failed, has not lost its place and is switched on. A sender
//   that waits can still give it.
// - A8, for B2 and S1. A reader that is loading goes on with its load when a
//   sender waits. When a sender stops or fails during the load, or the reader
//   itself is stopped or fails, the reader gives up the load and starts again
//   later.
// - A9, for B1 and B3. A component that does not load from its inputs takes
//   its position at the end of each sender's buffer at the moment it is
//   ready.
// - A10, for B3. A bootstrap provider is not a sender. It has no OUT port and
//   no buffer.
// - A11, for S5 and S1. A component that fails or is stopped gives back what
//   it had read. A component that comes back while a sender has ceased is in
//   the place of a reader that has just been told: it processes what was
//   logged before, and then waits.
// - A12, for F2. A drain and the single rule use the same test: the component
//   processes the records that were logged before a Graph Time. A drain is
//   over when the component has processed every record that it may process.
//   So a component does not begin to wait for a sender in the middle of a
//   drain: the drain is over, and the switch is off. A drain is over at once
//   where there is nothing to finish: in a source, in a component without its
//   starting data or its place, and in a component that waits for a sender. A
//   start during a drain ends the drain, and the component goes on.
// - A13, for M1. After a restart of the process each switch is as the user
//   left it. A drain that was running is over.
//
// What the model has
// - C1, C2. Components with IN ports and OUT ports. Each OUT port has a
//   buffer, and each reader has its position in it.
// - C5. The join of each component, with its window and its inside buffer.
// - C6. One step of a component: one record in, its state, and zero or one
//   record to each OUT port.
// - C8. Source Time in each record. Graph Time, which moves on only when a
//   component ceases processing or a drain is asked for: that is enough to
//   tell what was logged before.
// - S1 to S3, S5. The single rule, a sender that never waits, the reader
//   that loses its place and is in error, and the start by a person.
// - S4, S7. For each reader its position in the buffer and what it is doing,
//   and the readers that the graph calls slow.
// - S8, S9. The size of each buffer, which its component can change, and the
//   check before a push.
// - B1 to B7. The three ways to start, and the complete restart.
// - F1, F2. The switch, with start, stop and drain-then-stop.
// - M1. A restart of the process.
// - A component can fail and recover (S5, A11). A send that is refused under C3
//   is a failure of this kind: nothing of the step is kept.
//
// What the model leaves out
// - What a record holds: schemas and transforms (C3, C4), stores (C7), the
//   chain in the id of a record (C9), delayed work (C10), and the order and
//   the Source Times of the streams of a load (B2). A load is two steps: the
//   component gets its streams, and later it has pulled all of them.
// - Building, connecting and disposing a component, and adding or removing
//   one while the graph runs: `component_state.qnt` and
//   `dependency_wait.qnt`, and `graph_flow.qnt` for those states and this
//   flow together. This model is told from which components nothing more comes
//   once they are off (`leaves`): such a sender holds no reader back (S1).
//   A sender that is added again begins its buffers again, so its readers
//   restart completely.
// - Speeds (S4, S7). The model has no lengths of time, so it has no rate of
//   a reader. The graph calls a reader slow from its position and from what
//   it is doing.
// - The time that a message of the graph takes. A component sees its senders
//   as they are. So at the moment a component begins to wait under the single
//   rule it has read nothing that it must give back. A stop, a failure and a
//   lost place do leave such records, and the same step gives them back.
//
// Where DrasiLib differs today. No code follows this design yet, and the code
// was not compared with every rule. These points were confirmed in the code
// on 2026-12-28:
// - C2: the graph asks a source for its next output (`next`,
//   lib/src/graph/component/contract.rs). In C2 nothing asks: a component
//   pushes.
// - C2 and S3: a connection has a pipe of its own, of one of four kinds
//   (`PipeKind`, components/contracts/src/definition/entries.rs): a queue in
//   memory, a pipe that drops its oldest change when it is full, history in a
//   store, and a channel in a store with a position for each subscriber. In
//   C2 the buffer belongs to the OUT port and each reader has a position in
//   it. In S3 every buffer loses its oldest record when it is full, and the
//   reader that had not processed that record is in error.
// - S1: an edge in memory is switched off and on with the stops, the failures
//   and the starts of its subscriber (`EdgeDelivery`,
//   lib/src/graph/engine/edge_delivery.rs). The design has one rule in its
//   place: the notice with the Graph Time.
// - C5: the order of the changes of several inputs is the work of a ranked
//   input pipe (lib/src/graph/pipe/ranked.rs) or of a continuous model of the
//   kind `drasi.continuous-model/source-time-merge`. In C5 the join is a part
//   of every component.
// - F1 and F2: a start and a stop request change the state of a component
//   (`component_state.qnt`), and a component has the hooks `pause` and
//   `resume` (lib/src/graph/component/contract.rs). The design has one switch
//   for the flow, apart from the state, with start, stop and drain.
//   `graph_flow.qnt` has that switch and the states of `component_state.qnt`
//   together.
// - B5: a source that passes on the starting state of its provider holds its
//   own output (`hold_live`, lib/src/graph/bootstrap/relay.rs), and the
//   changes that are kept for a subscriber while it loads have a limit
//   (`BootstrapWindowLimits`, lib/src/graph/component/lifecycle.rs). In B5
//   the sender does not hold its output, and the reader keeps its position in
//   the sender's buffer while it loads.
// - M1: whether the changes on a connection outlive the process is a property
//   of its pipe (`PipeKind`: `Retained` and `Qos` keep them in a store). In
//   M1 and in `lcg.qnt` it is one choice for the whole graph.
// S3 to S5 and S7 to S9 have their present text since 2026-12-29. The code was
// not compared with them.
//
// Bounds: the instances have at most five components and three changes of a
// source, and at most two commands, one failure, one restart of the process,
// one start by a person and two changes of the size of a buffer.
module mcg {
  // ==== The rules that the mcg and the lcg share. This part is the same text in mcg.qnt and lcg.qnt.
  // ---- What an instance gives
  const N: int                                // the components are 0 to N - 1
  const CONNECTIONS: Set[(int, int, int)]     // C1: (sender, OUT port of the sender, reader). Each is one IN port of the reader.
  const SIZE: (int, int) -> int               // C2: the size of the buffer of each OUT port (component, port), at first
  const GROWS: Set[int]                       // S9: the components that check before each push, and make the buffer one larger when the push would make a reader lose its place
  const SIZES: Set[int]                       // S8: the sizes that a component gives a buffer while the graph runs
  const MAX_RESIZES: int
  const MAX_STARTS: int                       // S3: how many times a person starts a component that is in error
  const NO_BOOTSTRAP: Set[int]                // B1: the components that start empty
  const FROM_PROVIDER: Set[int]               // B3: the components that start from a bootstrap provider. Every other one starts from its inputs (B2).
  const WINDOW: int                           // C5: the ticks a join waits for a sender that lags
  const READ_AHEAD: int                       // how many records a join reads ahead into the inside buffer
  const CHANGES: int -> int                   // how many changes the outside gives each source
  const TIME: (int, int) -> int               // C8: the Source Time of the change (source, number)
  const SKIPS: Set[(int, int, int)]           // C6: (component, OUT port, step): the steps in which the component sends nothing to that port
  const OFF_AT_FIRST: Set[int]                // F1: the components whose switch is off at first
  const TARGETS: Set[int]                     // the components that commands and failures pick
  const COMMANDS: Set[str]                    // F2: the commands the user gives: "start", "stop", "drain"
  const MAX_COMMANDS: int
  const MAX_FAILURES: int
  const MAX_RESTARTS: int

  type Conn = (int, int, int)
  type Port = (int, int)
  // n: its number on its port. epoch: the epoch of its component. step: the step of its component that sent it.
  // t: its Source Time. at: the Graph Time at which it was pushed (A1). age: the ticks since it was pushed (C5).
  type Record = { n: int, epoch: int, step: int, t: int, at: int, age: int }
  type Entry = { k: Conn, n: int }            // C2: the inside buffer holds a reference to a record, not a copy
  type World = {
    now: int,                                 // C8: Graph Time
    flow: int -> str,                         // F1: the switch: "On", "Off" or "Draining"
    drainAt: int -> int,                      // F2: the Graph Time at which a drain was asked for
    failed: Set[int],
    phase: int -> str,                        // B: "New" (not started), "Loading" or "Ready"
    mode: int -> str,                         // "Working", or "Held" by the single rule (S1)
    since: int -> int,                        // S1: the Graph Time at which the component ceased processing; -1 while it is normal
    epoch: int -> int,                        // goes up when the buffers of the component begin again
    steps: int -> int,                        // the steps the component has taken in this epoch
    made: int -> int,                         // the changes a source has taken from the outside
    buf: Port -> List[Record],                // C2: the buffer of each OUT port
    size: Port -> int,                        // S8: the size of that buffer now
    base: Port -> int,                        // how many records have left that buffer in this epoch
    placed: Set[Conn],                        // the IN ports on which the reader has its position
    lost: Set[Conn],                          // S3, B7: the IN ports on which the reader has lost its place
    off: Set[Conn],                           // S3: the IN ports on which a push or a reduce took the place of the reader. The reader is in error, and the graph shows these inputs.
    leaves: Set[int],                         // S1: the components from which nothing more comes once they are off, because they or a sender of them leave the graph for good. No component leaves it here, so it is empty. `graph_flow.qnt` sets it (G5).
    done: Conn -> int,                        // how many records of the port the reader has processed, or has in its starting data
    read: Conn -> int,                        // how many the join has read into the inside buffer
    inside: int -> List[Entry],               // C5: the inside buffer of each component
    waited: int -> int,                       // C5: the ticks the join has waited for a sender that lags
    worked: int -> int,                       // C5: the ticks since the join began to work, up to its window
    passed: int -> int,                       // C5: the latest Source Time the component has processed
    lates: int -> int,                        // C5: the count of late records
    cover: Conn -> int,                       // for the checks only: the last record of the port that the state of the reader holds
    broke: Set[str],                          // for the checks only: the rules that a step broke
    used: { commands: int, failures: int, restarts: int, starts: int, resizes: int },
  }
  var w: World

  pure val ALL: Set[int] = 0.to(N - 1)
  pure val PORTS: Set[Port] = CONNECTIONS.map(k => (k._1, k._2))
  pure def portOf(k: Conn): Port = (k._1, k._2)
  pure def inputsOf(r: int): Set[Conn] = CONNECTIONS.filter(k => k._3 == r)
  pure def sendersOf(r: int): Set[int] = inputsOf(r).map(k => k._1)
  pure def portsOf(c: int): Set[Port] = PORTS.filter(p => p._1 == c)
  pure def subscribersOf(p: Port): Set[Conn] = CONNECTIONS.filter(k => portOf(k) == p)
  pure def isSource(c: int): bool = inputsOf(c) == Set()
  pure def fromInputs(c: int): bool = not(isSource(c)) and not(NO_BOOTSTRAP.contains(c)) and not(FROM_PROVIDER.contains(c))
  pure def least(s: Set[int], top: int): int = s.fold(top, (m, i) => if (i < m) i else m)
  // A component and every component upstream of it.
  pure def above(c: int): Set[int] = ALL.fold(Set(c), (s, i) => s.union(s.map(d => sendersOf(d)).flatten()))

  pure def end(x: World, p: Port): int = x.base.get(p) + x.buf.get(p).length()
  pure def recordOf(x: World, k: Conn, n: int): Record = x.buf.get(portOf(k))[n - 1 - x.base.get(portOf(k))]
  pure def hasLost(x: World, c: int): bool = inputsOf(c).exists(k => x.lost.contains(k))
  // S3: the component is in error: a push or a reduce took its place on an input.
  pure def inError(x: World, c: int): bool = inputsOf(c).exists(k => x.off.contains(k))

  // ---- S1, S2: normal operation, and what a component may still process
  // A component is normal when it processes: it has its starting data, its switch is not off, it has not failed,
  // it has not lost its place, it is not in error, and it does not wait. Any other component has ceased processing.
  pure def normal(x: World, c: int): bool = and {
    not(x.failed.contains(c)), x.flow.get(c) != "Off", x.phase.get(c) == "Ready", x.mode.get(c) == "Working",
    not(hasLost(x, c)), not(inError(x, c)) }
  // S1, G5: nothing more comes from the component until it begins its output again. It or a sender of it leaves the
  // graph for good, and it is off or has to restart completely.
  pure def isOver(x: World, c: int): bool = x.leaves.contains(c) and (x.flow.get(c) == "Off" or hasLost(x, c))
  // The sender of this IN port has ceased, and its reader is told so and waits for it. A sender from which nothing more
  // comes holds no reader. While a sender that leaves only waits it still does: it can go on and send a record with an
  // earlier Source Time than what the reader would take from another sender meanwhile, and a join must not overtake that.
  pure def ceasedFor(x: World, k: Conn): bool = not(normal(x, k._1)) and not(isOver(x, k._1))
  pure def senderCeased(x: World, r: int): bool = inputsOf(r).exists(k => ceasedFor(x, k))
  // S1, A12: a component processes only a record that was logged before this Graph Time: the earliest Graph Time
  // at which a sender of it ceased, and the Graph Time at which its own drain was asked for.
  pure def noticed(x: World, r: int): int =
    inputsOf(r).filter(k => ceasedFor(x, k)).fold(x.now + 1, (m, k) => if (x.since.get(k._1) < m) x.since.get(k._1) else m)
  pure def limit(x: World, r: int): int =
    if (x.flow.get(r) == "Draining" and x.drainAt.get(r) < noticed(x, r)) x.drainAt.get(r) else noticed(x, r)

  // ---- C2, S3, S8, S9: the buffer of an OUT port
  // The readers that have not processed the oldest record.
  pure def holders(x: World, p: Port): Set[Conn] = subscribersOf(p).filter(k => x.placed.contains(k) and x.done.get(k) == x.base.get(p))
  pure def full(x: World, p: Port): bool = x.buf.get(p).length() >= x.size.get(p)
  // S9: the readers that a push onto the port would move off the buffer now.
  pure def wouldLose(x: World, p: Port): Set[Conn] = if (full(x, p)) holders(x, p) else Set()
  // S3, S8, A11: the readers lose their place, and are in error. Each gives back what it had read.
  pure def movedOff(x: World, out: Set[Conn]): World = {
    val y = { ...x, placed: x.placed.exclude(out), lost: x.lost.union(out), off: x.off.union(out) }
    { ...y,
      inside: y.inside.keys().mapBy(c => if (out.exists(k => k._3 == c)) [] else y.inside.get(c)),
      read: y.read.keys().mapBy(k => if (out.exists(j => j._3 == k._3)) y.done.get(k) else y.read.get(k)),
      waited: y.waited.keys().mapBy(c => if (out.exists(k => k._3 == c)) 0 else y.waited.get(c)),
      worked: y.worked.keys().mapBy(c => if (out.exists(k => k._3 == c)) 0 else y.worked.get(c)) }
  }
  // C2, A2: a record leaves a buffer when every reader with a position has processed it.
  pure def trimmed(x: World, p: Port): World = {
    val keep = subscribersOf(p).filter(k => x.placed.contains(k)).fold(end(x, p), (m, k) => if (x.done.get(k) < m) x.done.get(k) else m)
    { ...x, buf: x.buf.set(p, x.buf.get(p).slice(keep - x.base.get(p), x.buf.get(p).length())), base: x.base.set(p, keep) }
  }
  pure def tidy(x: World): World = PORTS.fold(x, (y, p) => trimmed(y, p))
  // C2: a push. S9: a component that checks first makes the buffer one larger when the push would make a reader lose
  // its place. S3: the component never waits. At a full buffer the oldest record goes, and each reader that had not
  // processed it has lost its place and is in error.
  pure def pushed(x0: World, p: Port, step: int, t: int): World = {
    val x = if (GROWS.contains(p._1) and wouldLose(x0, p) != Set()) { ...x0, size: x0.size.setBy(p, n => n + 1) } else x0
    val over = full(x, p)
    val out = wouldLose(x, p)
    val b = x.buf.get(p)
    val y = movedOff(x, out)
    trimmed({ ...y,
      buf: y.buf.set(p, (if (over) b.tail() else b).append({ n: end(x, p) + 1, epoch: x.epoch.get(p._1), step: step, t: t, at: x.now, age: 0 })),
      base: y.base.set(p, if (over) x.base.get(p) + 1 else x.base.get(p)),
      broke: if (out.exists(k => normal(x0, k._3) and not(slow(x0).contains(k)))) y.broke.union(Set("unseen")) else y.broke }, p)
  }
  // S8: the component gives the buffer a new size. When a reduce leaves the buffer over its size, the oldest records go,
  // as at a push: each reader that had not processed them has lost its place and is in error.
  pure def canResize(x: World, p: Port, n: int): bool = and {
    x.used.resizes < MAX_RESIZES, SIZES.contains(n), n != x.size.get(p), not(x.failed.contains(p._1)) }
  pure def resized(x: World, p: Port, n: int): World = {
    val b = x.buf.get(p)
    val cut = if (b.length() > n) b.length() - n else 0
    val out = subscribersOf(p).filter(k => x.placed.contains(k) and x.done.get(k) < x.base.get(p) + cut)
    val y = movedOff(x, out)
    trimmed({ ...y,
      size: y.size.set(p, n), buf: y.buf.set(p, b.slice(cut, b.length())), base: y.base.set(p, x.base.get(p) + cut),
      used: { ...y.used, resizes: y.used.resizes + 1 } }, p)
  }
  // C6: the component sends to each OUT port, or not, by its own logic.
  pure def sent(x: World, c: int, step: int, t: int): World =
    portsOf(c).filter(p => not(SKIPS.contains((c, p._2, step)))).fold(x, (y, p) => pushed(y, p, step, t))

  // ---- C5: the join
  pure def unread(x: World, k: Conn): bool = x.placed.contains(k) and x.read.get(k) < end(x, portOf(k))
  pure def upNext(x: World, k: Conn): Record = recordOf(x, k, x.read.get(k) + 1)
  // The IN ports whose next record the component may still process (S1).
  pure def candidates(x: World, r: int): Set[Conn] = inputsOf(r).filter(k => if (unread(x, k)) upNext(x, k).at < limit(x, r) else false)
  // C5: the join keeps the order of each sender. Over two ports of one sender, the record of the earlier step goes first.
  pure def firsts(x: World, r: int): Set[Conn] = {
    val cs = candidates(x, r)
    cs.filter(k => cs.forall(j => or {
      j._1 != k._1, upNext(x, k).step < upNext(x, j).step, upNext(x, k).step == upNext(x, j).step and k._2 <= j._2 }))
  }
  // C5: the join waits up to its window for another sender that lags: one that is normal and has no record for it.
  pure def lagging(x: World, r: int): Set[int] = sendersOf(r).filter(s => normal(x, s) and not(candidates(x, r).exists(k => k._1 == s)))
  // C5: the window of a record begins when the record arrives, or when the join began to work again, if that is later.
  pure def joinWaits(x: World, r: int): bool = and {
    firsts(x, r) != Set(), lagging(x, r) != Set(), firsts(x, r).forall(k => upNext(x, k).age < WINDOW or x.worked.get(r) < WINDOW) }
  // C5: of the next records of its senders, the join takes the one with the earliest Source Time.
  pure def isPick(x: World, k: Conn): bool = {
    val fs = firsts(x, k._3)
    if (fs.contains(k) and not(joinWaits(x, k._3)))
      fs.forall(j => upNext(x, k).t < upNext(x, j).t or (upNext(x, k).t == upNext(x, j).t and k._1 <= j._1))
    else false
  }
  pure def canTake(x: World, k: Conn): bool =
    if (normal(x, k._3) and x.inside.get(k._3).length() < READ_AHEAD) isPick(x, k) else false
  pure def taken(x: World, k: Conn): World = { ...x,
    inside: x.inside.setBy(k._3, l => l.append({ k: k, n: x.read.get(k) + 1 })),
    read: x.read.setBy(k, n => n + 1), waited: x.waited.set(k._3, 0),
    broke: x.broke.union(Set(
      if (firsts(x, k._3).exists(j => upNext(x, j).t < upNext(x, k).t)) "pick" else "",
      if (lagging(x, k._3) != Set() and firsts(x, k._3).forall(j => upNext(x, j).age < WINDOW or x.worked.get(k._3) < WINDOW)) "window" else "",
    ).exclude(Set(""))) }
  pure def waitsWindow(x: World, r: int): bool =
    if (normal(x, r) and x.inside.get(r).length() < READ_AHEAD) joinWaits(x, r) else false
  // C5: time passes for a record from its arrival, and for a join from when it began to work, also while the
  // reader is in a step. So a tick can come while it changes something: a record in a buffer is younger than the
  // window, or a join has worked for less than its window. A join that waits its window is one of the two.
  pure def young(x: World): bool = PORTS.exists(p => x.buf.get(p).select(rec => rec.age < WINDOW) != [])
  pure def canTick(x: World): bool = young(x) or ALL.exists(r => normal(x, r) and x.worked.get(r) < WINDOW)
  // For the checks only: the join waits although one of the records that it can take has been there for its window.
  pure def overdue(x: World, r: int): bool =
    waitsWindow(x, r) and firsts(x, r).exists(k => upNext(x, k).age >= WINDOW and x.worked.get(r) >= WINDOW)
  // C5: one tick passes for every record in a buffer. A record is no older than the window: more says nothing.
  pure def aged(l: List[Record]): List[Record] =
    l.foldl([], (a, rec) => a.append({ ...rec, age: if (rec.age < WINDOW) rec.age + 1 else rec.age }))
  pure def ticked(x: World): World = { ...x, buf: PORTS.mapBy(p => aged(x.buf.get(p))),
    worked: ALL.mapBy(r => if (normal(x, r) and x.worked.get(r) < WINDOW) x.worked.get(r) + 1 else x.worked.get(r)),
    waited: ALL.mapBy(r => if (waitsWindow(x, r)) x.waited.get(r) + 1 else x.waited.get(r)),
    broke: if (ALL.exists(r => overdue(x, r))) x.broke.union(Set("overdue")) else x.broke }

  // ---- C6: one step of a component
  // The place in the inside buffer of the first record that the component may still process (S1).
  pure def nextIn(x: World, r: int): int = {
    val l = x.inside.get(r)
    least(l.indices().filter(i => recordOf(x, l[i].k, l[i].n).at < limit(x, r)), l.length())
  }
  pure def hasStep(x: World, c: int): bool =
    if (isSource(c)) x.flow.get(c) == "On" and x.made.get(c) < CHANGES.get(c) else nextIn(x, c) < x.inside.get(c).length()
  // A source takes a change from the outside and pushes it. S3: it never waits for a reader.
  pure def canCreate(x: World, c: int): bool = and { isSource(c), normal(x, c), hasStep(x, c) }
  pure def created(x: World, c: int): World = {
    val y = sent(x, c, x.steps.get(c) + 1, TIME.get((c, x.made.get(c) + 1)))
    { ...y, steps: y.steps.setBy(c, n => n + 1), made: y.made.setBy(c, n => n + 1),
      broke: if (x.flow.get(c) == "On" and not(x.failed.contains(c)) and x.mode.get(c) == "Working") y.broke
             else y.broke.union(Set("off")) }
  }
  // C6: a component processes one record from its inside buffer: the record, its state and what it sends, together.
  // S3: it never waits for a reader.
  pure def canProcess(x: World, r: int): bool = if (normal(x, r) and not(isSource(r))) hasStep(x, r) else false
  pure def processed(x: World, r: int): World = {
    val l = x.inside.get(r)
    val i = nextIn(x, r)
    val e = l[i]
    val rec = recordOf(x, e.k, e.n)
    val late = rec.t < x.passed.get(r)
    val faults = Set(
      if (e.n != x.cover.get(e.k) + 1) "order" else "",
      if (inputsOf(r).exists(k => ceasedFor(x, k) and rec.at >= x.since.get(k._1))) "later" else "",
      if (x.flow.get(r) == "Draining" and rec.at >= x.drainAt.get(r)) "drain" else "",
      if (x.flow.get(r) == "Off" or x.failed.contains(r) or x.phase.get(r) != "Ready" or x.mode.get(r) != "Working" or hasLost(x, r)
          or inError(x, r)) "off" else "",
      if (inputsOf(r).exists(j =>
            if (j._1 == e.k._1 and j != e.k and x.placed.contains(j) and x.done.get(j) < end(x, portOf(j)))
              recordOf(x, j, x.done.get(j) + 1).step < rec.step
            else false)) "sender" else "",
    ).exclude(Set(""))
    val y = trimmed({ ...x,
      inside: x.inside.set(r, l.slice(0, i).concat(l.slice(i + 1, l.length()))),
      done: x.done.setBy(e.k, n => n + 1), cover: x.cover.set(e.k, e.n),
      steps: x.steps.setBy(r, n => n + 1),
      passed: x.passed.set(r, if (late) x.passed.get(r) else rec.t),      // C5: a late record is delivered, marked and counted
      lates: x.lates.setBy(r, n => if (late) n + 1 else n),
      broke: x.broke.union(faults) }, portOf(e.k))
    sent(y, r, x.steps.get(r) + 1, rec.t)
  }
  // ---- S1: the single rule
  // The component gives back what it has read and not processed: each position goes back to the record
  // it must process next, and the inside buffer is dropped.
  pure def givenBack(x: World, r: int): World = { ...x,
    inside: x.inside.set(r, []), read: x.read.keys().mapBy(k => if (k._3 == r) x.done.get(k) else x.read.get(k)), waited: x.waited.set(r, 0),
    worked: x.worked.set(r, 0) }
  pure def nothingLeft(x: World, r: int): bool = nextIn(x, r) == x.inside.get(r).length() and candidates(x, r) == Set()
  // F2, A12: a drain is over when the component has processed every record that it may process: each record that was
  // logged before the drain was asked for, and before a sender ceased. So a component does not begin to wait in a drain.
  pure def drainIsOver(x: World, c: int): bool = if (x.flow.get(c) == "Draining") nothingLeft(x, c) else false
  // A sender has ceased, and the component has processed every record that was logged before that Graph Time.
  pure def canHold(x: World, r: int): bool =
    if (normal(x, r) and senderCeased(x, r) and not(drainIsOver(x, r))) nothingLeft(x, r) else false
  // For the checks only: a record that was logged before the notice is still not processed.
  pure def leftEarlier(x: World, r: int): bool = inputsOf(r).exists(k => x.placed.contains(k) and
    x.done.get(k).to(end(x, portOf(k)) - 1).exists(n =>
      inputsOf(r).forall(j => not(ceasedFor(x, j)) or recordOf(x, k, n + 1).at < x.since.get(j._1))))
  pure def held(x: World, r: int): World = { val y = givenBack(x, r) { ...y,
    mode: y.mode.set(r, "Held"), broke: if (leftEarlier(x, r)) y.broke.union(Set("early")) else y.broke } }

  // ---- B: how a component starts
  // A7: a sender can give its state when it has its own starting data, has not failed, has not lost its place and is switched on.
  pure def serves(x: World, s: int): bool = and {
    x.phase.get(s) == "Ready", not(x.failed.contains(s)), x.flow.get(s) != "Off", not(hasLost(x, s)) }
  // B4, A9: the reader takes its position at the end of each sender's buffer, as it is now.
  pure def placedAtEnd(x: World, r: int): World = { ...x,
    placed: x.placed.union(inputsOf(r)), lost: x.lost.exclude(inputsOf(r)),
    done: x.done.keys().mapBy(k => if (k._3 == r) end(x, portOf(k)) else x.done.get(k)),
    read: x.read.keys().mapBy(k => if (k._3 == r) end(x, portOf(k)) else x.read.get(k)),
    cover: x.cover.keys().mapBy(k => if (k._3 == r) end(x, portOf(k)) else x.cover.get(k)) }
  // S3: the graph never starts a component that is in error.
  pure def canStart(x: World, r: int): bool = and {
    not(isSource(r)), x.phase.get(r) == "New", not(x.failed.contains(r)), x.flow.get(r) == "On", not(inError(x, r)) }
  // B1: the component starts empty.
  pure def canBegin(x: World, r: int): bool = canStart(x, r) and NO_BOOTSTRAP.contains(r)
  pure def begun(x: World, r: int): World = { val y = placedAtEnd(x, r) { ...y, phase: y.phase.set(r, "Ready") } }
  // B2, B4, B5: the component gets the stream of each sender. The state it will pull matches the end of the
  // sender's buffer now, and it keeps that position while it loads. B3: or it begins to pull from its provider.
  pure def canOpen(x: World, r: int): bool =
    canStart(x, r) and (FROM_PROVIDER.contains(r) or (fromInputs(r) and sendersOf(r).forall(s => serves(x, s))))
  pure def opened(x: World, r: int): World = {
    val y = if (fromInputs(r)) placedAtEnd(x, r) else x
    { ...y, phase: y.phase.set(r, "Loading") }
  }
  // The component has pulled all of its starting data. B3, A9: only now is a component with a provider ready to be sent data.
  pure def canFinishLoad(x: World, r: int): bool = and {
    x.phase.get(r) == "Loading", not(x.failed.contains(r)), x.flow.get(r) != "Off" }
  pure def loaded(x: World, r: int): World = {
    val y = if (FROM_PROVIDER.contains(r)) placedAtEnd(x, r) else x
    { ...y, phase: y.phase.set(r, "Ready") }
  }
  // The component has no starting data and no position any more.
  pure def unplaced(x: World, r: int): World = { val y = givenBack(x, r) { ...y,
    placed: y.placed.exclude(inputsOf(r)), lost: y.lost.exclude(inputsOf(r)), phase: y.phase.set(r, "New") } }
  // B6: a component that has lost its place throws away all its state and starts again by its way. S3: one that is
  // in error does not, until a person starts it.
  // B7, A6: the buffers of its OUT ports begin again. Each of its readers has lost its place and restarts completely too,
  // and is not in error.
  pure def canRestart(x: World, r: int): bool = and {
    x.phase.get(r) == "Ready", hasLost(x, r), not(inError(x, r)), not(x.failed.contains(r)), x.flow.get(r) != "Off" }
  pure def restarted(x: World, r: int): World = {
    val mine = CONNECTIONS.filter(k => k._1 == r)
    val out = mine.filter(k => x.placed.contains(k))
    val y = out.map(k => k._3).fold(unplaced(x, r), (z, q) => givenBack(z, q))
    { ...y,
      epoch: y.epoch.setBy(r, n => n + 1), steps: y.steps.set(r, 0), passed: y.passed.set(r, 0), mode: y.mode.set(r, "Working"),
      buf: y.buf.keys().mapBy(p => if (p._1 == r) [] else y.buf.get(p)),
      base: y.base.keys().mapBy(p => if (p._1 == r) 0 else y.base.get(p)),
      placed: y.placed.exclude(mine), lost: y.lost.union(out) }
  }
  // S3: a person starts a component that is in error. It then starts completely (B6), by itself.
  pure def canStartAgain(x: World, c: int): bool = x.used.starts < MAX_STARTS and inError(x, c)
  pure def startedAgain(x: World, c: int): World = { ...x,
    off: x.off.exclude(inputsOf(c)), used: { ...x.used, starts: x.used.starts + 1 } }

  // ---- S4, S7: what a sender and the graph can find out about a reader
  // S7: what a reader is doing: it processes, it loads, it waits for another sender, or it is stopped or has failed.
  // A reader that is in error has failed. One that has not its starting data or its place yet starts.
  pure def doing(x: World, r: int): str =
    if (x.failed.contains(r) or inError(x, r)) "failed" else if (x.flow.get(r) == "Off") "stopped"
    else if (x.phase.get(r) == "Loading") "loads" else if (x.phase.get(r) != "Ready" or hasLost(x, r)) "starts"
    else if (x.mode.get(r) == "Held") "waits" else "processes"
  // S7: where a reader is in the buffer: how many records of the port it has still to process.
  pure def toProcess(x: World, k: Conn): int = end(x, portOf(k)) - x.done.get(k)
  // S4: the graph calls a reader slow when it processes and has not processed the oldest record of a full buffer. The
  // next push would take its place. A reader that only waits, loads, is stopped or has failed is not called slow.
  pure def slow(x: World): Set[Conn] =
    CONNECTIONS.filter(k => full(x, portOf(k)) and holders(x, portOf(k)).contains(k) and doing(x, k._3) == "processes")

  // ---- F: the switch. S5, A11: a failure.
  // The component stops processing: it gives back what it read, and gives up a load that it had not finished.
  pure def halted(x: World, c: int): World = {
    val y = if (x.phase.get(c) == "Loading") unplaced(x, c) else givenBack(x, c)
    { ...y, mode: y.mode.set(c, "Working") }
  }
  pure def canCommand(x: World, c: int, what: str): bool = and {
    x.used.commands < MAX_COMMANDS, TARGETS.contains(c), COMMANDS.contains(what),
    or { what == "start" and x.flow.get(c) != "On", what == "stop" and x.flow.get(c) != "Off", what == "drain" and x.flow.get(c) == "On" } }
  // F2: a drain is a stop at once for a component that has nothing to finish: a source, and a component without its starting data.
  pure def commanded(x: World, c: int, what: str): World = {
    val y = { ...x, used: { ...x.used, commands: x.used.commands + 1 } }
    if (what == "start") { ...y, flow: y.flow.set(c, "On") }
    else if (what == "stop" or isSource(c) or x.phase.get(c) != "Ready") { val z = halted(y, c) { ...z, flow: z.flow.set(c, "Off") } }
    else { ...y, flow: y.flow.set(c, "Draining"), drainAt: y.drainAt.set(c, x.now + 1), now: x.now + 1 }
  }
  // F2: the drain is over. The switch of the component is off.
  pure def canFinishDrain(x: World, c: int): bool = if (normal(x, c)) drainIsOver(x, c) else false
  pure def drained(x: World, c: int): World = { val y = halted(x, c) { ...y, flow: y.flow.set(c, "Off"),
    broke: if (inputsOf(c).exists(k =>
                 if (x.placed.contains(k) and x.done.get(k) < end(x, portOf(k)))
                   recordOf(x, k, x.done.get(k) + 1).at < x.drainAt.get(c) and
                   inputsOf(c).forall(j => not(ceasedFor(x, j)) or recordOf(x, k, x.done.get(k) + 1).at < x.since.get(j._1))
                 else false)) y.broke.union(Set("undrained")) else y.broke } }
  pure def canFail(x: World, c: int): bool = x.used.failures < MAX_FAILURES and TARGETS.contains(c) and not(x.failed.contains(c))
  pure def broken(x: World, c: int): World = { val y = halted(x, c) { ...y,
    failed: y.failed.union(Set(c)), used: { ...y.used, failures: y.used.failures + 1 } } }
  pure def canRecover(x: World, c: int): bool = x.failed.contains(c)
  pure def recovered(x: World, c: int): World = { ...x, failed: x.failed.exclude(Set(c)) }

  // ---- What follows from a step at once
  // A8: a component that loads from its inputs gives up the load when a sender can no longer give its state.
  // S3: it gives up the load too when a push or a reduce took its place.
  // S2: a component that waits for a sender works again when all its senders are normal. This goes down the graph.
  // F2, A12: a drain is over at once in a component that has nothing to finish: one without its starting data or its
  // place, and one that waits for a sender.
  pure def settled(x: World): World = tidy(ALL.fold(x, (a, i) => {
    val y = tidy(a)
    val gaveUp = ALL.filter(r => y.phase.get(r) == "Loading" and fromInputs(r) and (hasLost(y, r) or not(sendersOf(r).forall(s => serves(y, s)))))
    val v = gaveUp.fold(y, (b, r) => unplaced(b, r))
    val over = ALL.filter(c => v.flow.get(c) == "Draining" and (v.phase.get(c) != "Ready" or hasLost(v, c) or v.mode.get(c) == "Held"))
    val z = { ...v, flow: ALL.mapBy(c => if (over.contains(c)) "Off" else v.flow.get(c)) }
    val up = ALL.filter(c => z.mode.get(c) == "Held" and not(senderCeased(z, c)))
    { ...z, mode: ALL.mapBy(c => if (up.contains(c)) "Working" else z.mode.get(c)) }
  }))
  // S1, C8: the graph notes the Graph Time at which a component ceased processing.
  pure def stamped(old: World, x: World): World = {
    val ceasedNow = ALL.filter(c => normal(old, c) and not(normal(x, c)))
    { ...x,
      now: if (ceasedNow != Set()) old.now + 1 else x.now,
      since: ALL.mapBy(c => if (normal(x, c)) -1 else if (ceasedNow.contains(c)) old.now + 1 else x.since.get(c)) }
  }
  // For the checks only: a component is Ready after a load that a failure or a stop cut.
  pure def loadChecked(old: World, y: World): World = {
    val wrong = ALL.exists(c => and {
      old.phase.get(c) == "Loading", y.phase.get(c) == "Ready",
      or { old.failed.contains(c), y.failed.contains(c), old.flow.get(c) == "Off", y.flow.get(c) == "Off" } })
    { ...y, broke: if (wrong) y.broke.union(Set("cut")) else y.broke }
  }
  pure def after(old: World, x: World): World = loadChecked(old, stamped(old, settled(x)))

  // ---- The graph at first
  pure val FIRST: World = {
    val x: World = {
      now: 0, flow: ALL.mapBy(c => if (OFF_AT_FIRST.contains(c)) "Off" else "On"), drainAt: ALL.mapBy(c => 0), failed: Set(),
      phase: ALL.mapBy(c => if (isSource(c)) "Ready" else "New"), mode: ALL.mapBy(c => "Working"), since: ALL.mapBy(c => 0),
      epoch: ALL.mapBy(c => 0), steps: ALL.mapBy(c => 0), made: ALL.mapBy(c => 0),
      buf: PORTS.mapBy(p => []), size: PORTS.mapBy(p => SIZE.get(p)), base: PORTS.mapBy(p => 0), placed: Set(), lost: Set(),
      off: Set(), leaves: Set(), done: CONNECTIONS.mapBy(k => 0), read: CONNECTIONS.mapBy(k => 0), inside: ALL.mapBy(c => []),
      waited: ALL.mapBy(c => 0), worked: ALL.mapBy(c => 0), passed: ALL.mapBy(c => 0), lates: ALL.mapBy(c => 0),
      cover: CONNECTIONS.mapBy(k => 0), broke: Set(), used: { commands: 0, failures: 0, restarts: 0, starts: 0, resizes: 0 } }
    stamped(x, x)
  }

  // ---- The checks. Each names the rules that it tests.
  // [C2, S8, B7, A6] The position of a reader is inside the buffer: not before its oldest record and not after its end.
  val everyPositionIsInsideItsBuffer = w.placed.forall(k => and {
    w.base.get(portOf(k)) <= w.done.get(k), w.done.get(k) <= w.read.get(k), w.read.get(k) <= end(w, portOf(k)) })
  // [C2, S8] A buffer never holds more than its size, also after its component made it smaller.
  val noBufferIsOverItsSize = PORTS.forall(p => w.buf.get(p).length() <= w.size.get(p))
  // [C2, A2] A record leaves a buffer when every reader with a position has processed it, and not before.
  val aBufferKeepsWhatAReaderHasNotProcessed = PORTS.forall(p => {
    val readers = subscribersOf(p).filter(k => w.placed.contains(k))
    if (readers == Set()) w.buf.get(p) == [] else readers.exists(k => w.done.get(k) == w.base.get(p))
  })
  // [C2, C6, B4, B7] A reader gets each record of a port once and in order, from the position that its starting data gave.
  val aReaderGetsEachRecordOnceAndInOrder = not(w.broke.contains("order")) and w.placed.forall(k => w.cover.get(k) == w.done.get(k))
  // [C5] The inside buffer holds the next records of each IN port, in the order of that port.
  val theInsideBufferKeepsTheOrderOfEachPort = ALL.forall(r => inputsOf(r).forall(k => {
    val mine = w.inside.get(r).select(e => e.k == k)
    mine.length() == w.read.get(k) - w.done.get(k) and mine.indices().forall(i => mine[i].n == w.done.get(k) + 1 + i)
  }))
  // [C5] Of the next records of its senders, the join takes the one with the earliest Source Time.
  val theJoinTakesTheEarliestSourceTime = not(w.broke.contains("pick"))
  // [C5] The join takes a record while another sender lags only after one of the records that it can take has been there for its window, in which the join worked.
  val theJoinWaitsItsWindowForASenderThatLags = not(w.broke.contains("window"))
  // [C5] No record that the join can take waits for a sender that lags longer than its window, in which the join worked.
  val noRecordWaitsLongerThanItsWindow = not(w.broke.contains("overdue"))
  // [C5] Time passes for a record from its arrival: a tick can come while a record in a buffer is younger than the
  // window, also while its reader is in a step.
  val timePassesWhileARecordIsYoung = young(w) implies canTick(w)
  // [C5] The join keeps the order of each sender, also over two ports of that sender.
  val theJoinKeepsTheOrderOfEachSender = not(w.broke.contains("sender")) and ALL.forall(r => {
    val l = w.inside.get(r)
    l.indices().forall(i => l.indices().forall(j => or {
      i >= j, l[i].k._1 != l[j].k._1, recordOf(w, l[i].k, l[i].n).step <= recordOf(w, l[j].k, l[j].n).step }))
  })
  // [B6, B7, A6] Every record in a buffer is of the present epoch of its component, and has the next number of its port.
  val aBufferHoldsOnlyRecordsOfThePresentEpoch = PORTS.forall(p => w.buf.get(p).indices().forall(i => and {
    w.buf.get(p)[i].epoch == w.epoch.get(p._1), w.buf.get(p)[i].n == w.base.get(p) + 1 + i }))
  // [S1, A11] A component that does not process has given back what it read: its inside buffer is empty,
  // and each position is at the record it must process next.
  val aComponentThatDoesNotProcessHoldsNothingRead = ALL.forall(r => or {
    normal(w, r),
    w.inside.get(r) == [] and inputsOf(r).forall(k => w.read.get(k) == w.done.get(k)) })
  // [S1, A1] After the notice a component processes only a record that was logged before that Graph Time.
  val afterANoticeOnlyEarlierRecordsAreProcessed = not(w.broke.contains("later"))
  // [S1] A component begins to wait only when it has processed every record that was logged before the notice.
  val aComponentWaitsOnlyAfterItProcessedWhatWasLoggedBefore = not(w.broke.contains("early"))
  // [S1, A1] The notice names the right Graph Time. A component with one sender that waits has nothing left in that
  // sender's buffer: every record there was logged before the sender ceased.
  val aComponentWithOneSenderThatWaitsHasNothingLeft = ALL.forall(c => or {
    w.mode.get(c) != "Held", sendersOf(c).size() != 1,
    inputsOf(c).forall(k => not(w.placed.contains(k)) or w.done.get(k) == end(w, portOf(k))) })
  // [S1, S3, C8] The graph has the Graph Time at which each component ceased processing: a component that is switched
  // off, has failed, has not its starting data, waits, has lost its place or is in error. It has none for any other
  // component.
  val theGraphKnowsWhenAComponentCeased = ALL.forall(c => {
    val ceased = or {
      w.flow.get(c) == "Off", w.failed.contains(c), w.phase.get(c) != "Ready", w.mode.get(c) != "Working", hasLost(w, c),
      inError(w, c) }
    ceased == (w.since.get(c) != -1) and w.since.get(c) <= w.now })
  // [S2] A component that waits under the single rule works again as soon as all its senders are normal.
  val aComponentWaitsOnlyWhileASenderIsNotNormal = ALL.forall(r => w.mode.get(r) != "Held" or senderCeased(w, r))
  // [S3, B5] A sender never waits for a reader. A component that is normal and has a step to take can take it, whatever
  // its readers do and however full its buffers are.
  val aSenderNeverWaitsForAReader = ALL.forall(c =>
    not(normal(w, c) and hasStep(w, c)) or (if (isSource(c)) canCreate(w, c) else canProcess(w, c)))
  // [S3, S8] A reader that is in error has no position on the input that caused the error, and the graph shows that
  // input. The reader has lost its place there, or it has given up its load and has no starting data.
  val aReaderInErrorHasNoPlaceOnTheInputThatCausedIt = w.off.forall(k => and {
    not(w.placed.contains(k)), w.lost.contains(k) or w.phase.get(k._3) == "New" })
  // [S3, S5] The graph never starts a component that is in error: it has no step to take by itself.
  val theGraphNeverStartsAComponentThatIsInError = ALL.forall(c => not(inError(w, c)) or and {
    not(canCreate(w, c)), not(canProcess(w, c)), not(canHold(w, c)), not(canBegin(w, c)), not(canOpen(w, c)),
    not(canFinishLoad(w, c)), not(canRestart(w, c)), inputsOf(c).forall(k => not(canTake(w, k))) })
  // [S4, S7] The graph calls a reader slow only when it processes. A reader that waits for another sender, loads, is
  // stopped or has failed is not called slow.
  val onlyAReaderThatProcessesIsCalledSlow = slow(w).forall(k => and {
    normal(w, k._3), w.placed.contains(k), toProcess(w, k) == w.size.get(portOf(k)) })
  // [S4] The graph has called a reader slow before a push takes its place while it processes.
  val aReaderThatProcessesIsCalledSlowBeforeAPushTakesItsPlace = not(w.broke.contains("unseen"))
  // [B1, B3, A3, A9] A component that has not started, or that still loads from a provider, has no position: nothing is kept
  // for it.
  val aReaderThatIsNotReadyHasNoPosition = ALL.forall(r => or {
    w.phase.get(r) == "Ready", w.phase.get(r) == "Loading" and fromInputs(r),
    inputsOf(r).forall(k => not(w.placed.contains(k))) and w.inside.get(r) == [] })
  // [B2, B4, B5] A component that loads from its inputs has its position in each sender's buffer, and has processed nothing.
  val aReaderThatLoadsKeepsItsPosition = ALL.forall(r => or {
    not(w.phase.get(r) == "Loading" and fromInputs(r)),
    inputsOf(r).forall(k => w.placed.contains(k)) and w.steps.get(r) == 0 and w.inside.get(r) == [] })
  // [A7, A8] A component loads from its inputs only while each sender can give its state: the sender has its own
  // starting data, has not failed, is not switched off and has not lost its place.
  val aComponentLoadsOnlyFromSendersThatCanGiveTheirState = ALL.forall(r => or {
    not(w.phase.get(r) == "Loading" and fromInputs(r)),
    sendersOf(r).forall(s => and {
      w.phase.get(s) == "Ready", not(w.failed.contains(s)), w.flow.get(s) != "Off", not(hasLost(w, s)) }) })
  // [F2, A12, A13] A drain runs only in a component that has something to finish: it has its starting data and its
  // place, and it does not wait for a sender.
  val aDrainRunsOnlyWhereThereIsSomethingToFinish = ALL.forall(c =>
    w.flow.get(c) != "Draining" or (w.phase.get(c) == "Ready" and not(hasLost(w, c)) and w.mode.get(c) != "Held"))
  // [B6] A component that starts again has nothing left: no step, no record in its buffers and no position.
  val aComponentThatStartsAgainHasNothingLeft = ALL.forall(r => or {
    w.phase.get(r) != "New",
    and { w.steps.get(r) == 0, portsOf(r).forall(p => w.buf.get(p) == []), inputsOf(r).forall(k => not(w.placed.contains(k))) } })
  // [F1, S2, S3, B6] Only a component that is normal handles data: switched on, with its starting data, not failed,
  // not waiting, and with its place on every input.
  val onlyANormalComponentHandlesData = not(w.broke.contains("off"))
  // [F2, A12] A drain processes only what was logged before it was asked for.
  val aDrainTakesOnlyWhatWaitedWhenItWasAsked = not(w.broke.contains("drain"))
  // [F2, A12] A drain that ends by itself is over only when the component has processed all that was logged before it
  // was asked for, and before a sender ceased. A stop, a start or a failure can end a drain earlier: this check says
  // nothing about such a drain.
  val aDrainProcessesAllThatWasLoggedBeforeItWasAsked = not(w.broke.contains("undrained"))

  // [B2, A9, S5] A load is complete only when the component has pulled all of its starting data. A load that a
  // failure or a stop of the component cut is not complete: the component starts it again.
  val aLoadThatWasCutIsNotComplete = not(w.broke.contains("cut"))

  // Progress: what it means that the work is done, and that something can still happen by itself.
  pure def upToDate(x: World, c: int): bool =
    if (isSource(c)) x.made.get(c) == CHANGES.get(c)
    else and { x.phase.get(c) == "Ready", x.mode.get(c) == "Working", x.inside.get(c) == [],
               inputsOf(c).forall(k => x.placed.contains(k) and x.done.get(k) == end(x, portOf(k))) }
  // S3: a component that is in error waits for a person, and so does each component that reads it, at once or through
  // others.
  pure def workIsDone(x: World): bool = and {
    ALL.forall(c => x.flow.get(c) != "Draining"),                                       // F2: no drain is still running
    ALL.forall(c => above(c).exists(d => x.flow.get(d) != "On" or inError(x, d)) or upToDate(x, c)) }
  // What can still happen by itself. A start by a person and a change of the size of a buffer are not among these.
  pure def busy(x: World): bool = or {
    ALL.exists(c => or {
      canCreate(x, c), canProcess(x, c), canHold(x, c), canBegin(x, c), canOpen(x, c),
      canFinishLoad(x, c), canRestart(x, c), canFinishDrain(x, c), canRecover(x, c) }),
    CONNECTIONS.exists(k => canTake(x, k)), canTick(x) }
  // [S1] The notice goes on down the graph: whenever nothing more can happen by itself, each reader of a component
  // that has ceased processing has ceased too.
  val theNoticeGoesOnDownTheGraph =
    busy(w) or ALL.forall(r => w.since.get(r) != -1 or inputsOf(r).forall(k =>
      w.since.get(k._1) == -1 or isOver(w, k._1)))
  // Every check above, together. An instance checks them in one run.
  val theSharedRulesHold = and {
    everyPositionIsInsideItsBuffer,
    noBufferIsOverItsSize,
    aBufferKeepsWhatAReaderHasNotProcessed,
    aReaderGetsEachRecordOnceAndInOrder,
    theInsideBufferKeepsTheOrderOfEachPort,
    theJoinTakesTheEarliestSourceTime,
    theJoinWaitsItsWindowForASenderThatLags,
    noRecordWaitsLongerThanItsWindow,
    timePassesWhileARecordIsYoung,
    theJoinKeepsTheOrderOfEachSender,
    aBufferHoldsOnlyRecordsOfThePresentEpoch,
    aComponentThatDoesNotProcessHoldsNothingRead,
    afterANoticeOnlyEarlierRecordsAreProcessed,
    aComponentWaitsOnlyAfterItProcessedWhatWasLoggedBefore,
    aLoadThatWasCutIsNotComplete,
    aComponentWithOneSenderThatWaitsHasNothingLeft,
    theGraphKnowsWhenAComponentCeased,
    aComponentWaitsOnlyWhileASenderIsNotNormal,
    aSenderNeverWaitsForAReader,
    aReaderInErrorHasNoPlaceOnTheInputThatCausedIt,
    theGraphNeverStartsAComponentThatIsInError,
    onlyAReaderThatProcessesIsCalledSlow,
    aReaderThatProcessesIsCalledSlowBeforeAPushTakesItsPlace,
    aReaderThatIsNotReadyHasNoPosition,
    aReaderThatLoadsKeepsItsPosition,
    aComponentLoadsOnlyFromSendersThatCanGiveTheirState,
    aDrainRunsOnlyWhereThereIsSomethingToFinish,
    aComponentThatStartsAgainHasNothingLeft,
    onlyANormalComponentHandlesData,
    aDrainTakesOnlyWhatWaitedWhenItWasAsked,
    aDrainProcessesAllThatWasLoggedBeforeItWasAsked,
    theNoticeGoesOnDownTheGraph,
  }
  // ==== The end of the shared part.

  // ---- M1: a restart of the process. Nothing of the data that flowed is left, and every component starts again by its way:
  // one that was in error too. Each buffer has the size of its definition again.
  // A13: each switch is as the user left it. A drain that was running is over: there is nothing left to finish.
  pure def canRestartProcess(x: World): bool = x.used.restarts < MAX_RESTARTS
  pure def processRestarted(x: World): World = { ...x,
    failed: Set(),
    phase: ALL.mapBy(c => if (isSource(c)) "Ready" else "New"), mode: ALL.mapBy(c => "Working"),
    epoch: ALL.mapBy(c => x.epoch.get(c) + 1), steps: ALL.mapBy(c => 0),
    buf: PORTS.mapBy(p => []), size: PORTS.mapBy(p => SIZE.get(p)), base: PORTS.mapBy(p => 0), placed: Set(), lost: Set(),
    off: Set(), done: CONNECTIONS.mapBy(k => 0), read: CONNECTIONS.mapBy(k => 0), cover: CONNECTIONS.mapBy(k => 0),
    inside: ALL.mapBy(c => []), waited: ALL.mapBy(c => 0), worked: ALL.mapBy(c => 0), passed: ALL.mapBy(c => 0), lates: ALL.mapBy(c => 0),
    used: { ...x.used, restarts: x.used.restarts + 1 } }

  // ---- The steps
  action init = w' = FIRST
  action create = { nondet c = ALL.oneOf() all { canCreate(w, c), w' = after(w, created(w, c)) } }
  action take = { nondet k = CONNECTIONS.oneOf() all { canTake(w, k), w' = after(w, taken(w, k)) } }
  action process = { nondet c = ALL.oneOf() all { canProcess(w, c), w' = after(w, processed(w, c)) } }
  action hold = { nondet c = ALL.oneOf() all { canHold(w, c), w' = after(w, held(w, c)) } }
  action begin = { nondet c = ALL.oneOf() all { canBegin(w, c), w' = after(w, begun(w, c)) } }
  action openStreams = { nondet c = ALL.oneOf() all { canOpen(w, c), w' = after(w, opened(w, c)) } }
  action finishLoad = { nondet c = ALL.oneOf() all { canFinishLoad(w, c), w' = after(w, loaded(w, c)) } }
  action restart = { nondet c = ALL.oneOf() all { canRestart(w, c), w' = after(w, restarted(w, c)) } }
  action finishDrain = { nondet c = ALL.oneOf() all { canFinishDrain(w, c), w' = after(w, drained(w, c)) } }
  action recover = { nondet c = ALL.oneOf() all { canRecover(w, c), w' = after(w, recovered(w, c)) } }
  action tick = all { canTick(w), w' = ticked(w) }
  action command = {
    nondet c = ALL.oneOf()
    nondet what = Set("start", "stop", "drain").oneOf()
    all { canCommand(w, c, what), w' = after(w, commanded(w, c, what)) }
  }
  action failure = { nondet c = ALL.oneOf() all { canFail(w, c), w' = after(w, broken(w, c)) } }
  action restartProcess = all { canRestartProcess(w), w' = after(w, processRestarted(w)) }
  // S3: a person starts a component that is in error.
  action startAgain = { nondet c = ALL.oneOf() all { canStartAgain(w, c), w' = after(w, startedAgain(w, c)) } }
  // S8: a component makes one of its buffers larger or smaller.
  action resize = {
    nondet p = PORTS.oneOf()
    nondet n = SIZES.union(Set(0)).oneOf()      // zero is no size of SIZES: it stands for no choice where SIZES is empty
    all { canResize(w, p, n), w' = after(w, resized(w, p, n)) }
  }
  action step = any {
    create, take, process, hold, begin, openStreams, finishLoad, restart, finishDrain, recover, tick,
    command, failure, restartProcess, startAgain, resize,
  }

  // ---- The checks of the memory graph
  // [S1, S2, S3, B1, B2, B3, B5, B6, F2, M1] Whenever nothing more can happen by itself, no drain is still running, every
  // source whose switch is on has pushed all its changes, whatever its readers do, and every component has its starting
  // data and has processed everything, unless a component at or before it is switched off or is in error.
  val whenNothingMoreCanHappenTheWorkIsDone = busy(w) or workIsDone(w)
  // [S1, S2, S3, B5] The same as a statement about time: in the end the work is done, however slow a reader is.
  temporal inTheEndTheWorkIsDone = weakFair(step, w) implies eventually(always(workIsDone(w)))

  // Every check that must hold in every state, together.
  val allTheRulesHold = and { theSharedRulesHold, whenNothingMoreCanHappenTheWorkIsDone }

  // Witnesses. Each says that something never happens, and is expected to be violated: the model can do it.
  val noComponentWaitsForASender = ALL.forall(c => w.mode.get(c) != "Held")
  val noNoticeGoesOnDownTheGraph = ALL.forall(c => w.mode.get(c) != "Held" or not(sendersOf(c).exists(s => w.mode.get(s) == "Held")))
  val noWaitingComponentLeavesARecordForLater = ALL.forall(c =>
    w.mode.get(c) != "Held" or inputsOf(c).forall(k => not(w.placed.contains(k)) or w.done.get(k) == end(w, portOf(k))))
  val noReaderLosesItsPlace = w.lost == Set()
  // [S3, S5, S9] No component is in error. This holds only where no reader can lose its place by a push or a reduce:
  // every buffer has room for all the records, or its component makes it larger before each push that would take a
  // place. There a component that fails goes on from where it was. On the other graphs it is a witness.
  val noComponentIsInError = w.off == Set()
  // [S3, S5, S8] No component restarts completely. This holds where no person starts a component: the graph never
  // starts a component that is in error again by itself. Where a person does, it is a witness.
  val noComponentRestartsCompletely = ALL.forall(c => w.epoch.get(c) == w.used.restarts)
  val noReaderThatLoadsLosesItsPlace = ALL.forall(c => not(inError(w, c) and w.phase.get(c) == "New"))
  val noFailedComponentIsInError = ALL.forall(c => not(w.failed.contains(c) and inError(w, c)))
  val noStoppedComponentIsInError = ALL.forall(c => not(w.flow.get(c) == "Off" and inError(w, c)))
  val noWaitingComponentIsInError = ALL.forall(c => not(w.mode.get(c) == "Held" and inError(w, c)))
  val noReaderIsCalledSlow = slow(w) == Set()
  val noReaderThatWaitsIsAtTheEndOfAFullBuffer = CONNECTIONS.forall(k =>
    not(doing(w, k._3) == "waits" and full(w, portOf(k)) and holders(w, portOf(k)).contains(k)))
  val noBufferChangesItsSize = PORTS.forall(p => w.size.get(p) == SIZE.get(p))
  val noReaderOfAComponentInErrorWaits = CONNECTIONS.forall(k => not(inError(w, k._1) and w.mode.get(k._3) == "Held"))
  val noRestartGoesOnDownTheGraph = CONNECTIONS.forall(k => w.epoch.get(k._1) == w.used.restarts or w.epoch.get(k._3) == w.used.restarts)
  val noReaderStartsAfterItsSenderHasPushed = ALL.forall(r =>
    not(w.phase.get(r) == "Ready" and w.steps.get(r) == 0) or inputsOf(r).forall(k => not(w.placed.contains(k)) or w.done.get(k) == 0))
  val noJoinWaitsItsWindow = ALL.forall(r => w.waited.get(r) == 0)
  // [C5] No record is counted late. This holds only where every reader gets its records in the order of their Source
  // Times. On the other graphs it is a witness.
  val noRecordIsLate = ALL.forall(r => w.lates.get(r) == 0)
  val noComponentSendsNothingForARecord = ALL.forall(c => portsOf(c).forall(p => end(w, p) == w.steps.get(c)))
  val noDrainIsRunning = ALL.forall(c => w.flow.get(c) != "Draining")
  val noDrainLeavesARecordForLater = ALL.forall(c =>
    w.flow.get(c) != "Draining" or inputsOf(c).forall(k => not(unread(w, k)) or upNext(w, k).at < w.drainAt.get(c)))
}

// ---- One sender, two readers: `orders` (0) -> `big-orders` (1) -> `email` (3), and `audit` (2) reads `orders` too.
// No person starts a component.
module fanout {
  import mcg(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: fanout invariant allTheRulesHold holds
// check: fanout temporal inTheEndTheWorkIsDone holds -- progress
// check: fanout invariant noRecordIsLate holds -- `orders` is the only source and its Source Times are in order
// check: fanout invariant noComponentRestartsCompletely holds -- by S3 the graph never starts a reader that is in error again by itself
// check: fanout invariant noComponentIsInError violated -- witness: `orders` goes on at its full buffer, and a reader that is slower is in error
// check: fanout invariant noReaderIsCalledSlow violated -- witness: `audit` processes and is at the oldest record of the full buffer of `orders`
// check: fanout invariant noComponentWaitsForASender violated -- witness: `email` waits because `big-orders` is in error
// check: fanout invariant noReaderOfAComponentInErrorWaits violated -- witness: `email` waits because `big-orders` is in error
// check: fanout invariant noReaderThatLoadsLosesItsPlace violated -- witness: `orders` does not wait for a reader that still loads, and that reader is in error
// check: fanout invariant noReaderStartsAfterItsSenderHasPushed violated -- witness: a reader gets its streams after `orders` has pushed

// ---- Two senders: `left` (0) and `right` (1) -> `joined` (2) -> `email` (4). `audit` (3) reads `left` too.
// A person can start one component that is in error.
module fanin {
  import mcg(
    N = 5, CONNECTIONS = Set((0, 0, 2), (1, 0, 2), (0, 0, 3), (2, 0, 4)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 2, 2 -> 0, 3 -> 0, 4 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 4, (1, 1) -> 2, (1, 2) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 1
  ).*
}
// check: fanin invariant allTheRulesHold holds
// check: fanin invariant noReaderLosesItsPlace violated -- witness: `right` goes on, and `joined` loses its place in the buffer of `right`
// check: fanin invariant noComponentRestartsCompletely violated -- witness: a person starts `joined`, and it restarts completely
// check: fanin invariant noRestartGoesOnDownTheGraph violated -- witness: `email` restarts completely because `joined` did
// check: fanin invariant noJoinWaitsItsWindow violated -- witness: the join of `joined` waits for the sender that lags
// check: fanin invariant noRecordIsLate violated -- witness: a record of one sender comes after a later record of the other

// ---- The diamond: `orders` (0) -> `big-orders` (1) and `rush-orders` (2) -> `all-orders` (3). `email` (4) reads `big-orders` too.
module diamond {
  import mcg(
    N = 5, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3), (1, 0, 4)), SIZE = Map((0, 0) -> 2, (1, 0) -> 1, (2, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0, 3 -> 0, 4 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: diamond invariant allTheRulesHold holds
// check: diamond invariant noReaderLosesItsPlace violated -- witness: `rush-orders` goes on, and `all-orders` loses its place in the buffer of `rush-orders`
// check: diamond invariant noRecordIsLate violated -- witness: `rush-orders` sends the second change of `orders` before `big-orders` sends the first, and the first is late at `all-orders`

// ---- The three ways to start: `big-orders` (1) from its inputs, `audit` (2) empty, `email` (3) from a provider. All read `orders` (0).
module three_starts {
  import mcg(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (0, 0, 3)), SIZE = Map((0, 0) -> 2),
    NO_BOOTSTRAP = Set(2), FROM_PROVIDER = Set(3), WINDOW = 0, READ_AHEAD = 2,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: three_starts invariant allTheRulesHold holds
// check: three_starts temporal inTheEndTheWorkIsDone holds -- progress
// check: three_starts invariant noReaderStartsAfterItsSenderHasPushed violated -- witness: a reader starts after `orders` has pushed

// ---- The switch: `orders` (0) -> `big-orders` (1) -> `email` (2). The user stops `big-orders`, and starts it again.
// A person can start one component that is in error.
module switch_stop {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set("start", "stop"), MAX_COMMANDS = 2, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 1
  ).*
}
// check: switch_stop invariant allTheRulesHold holds
// check: switch_stop temporal inTheEndTheWorkIsDone holds -- progress
// check: switch_stop invariant noStoppedComponentIsInError violated -- witness: `big-orders` is stopped, `orders` goes on, and `big-orders` is in error
// check: switch_stop invariant noRestartGoesOnDownTheGraph violated -- witness: a person starts `big-orders`, it restarts completely, and then `email`

// The same chain. The user asks `orders` or `big-orders` to drain and stop, and starts it again. One of them can fail once.
module switch_drain {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 2, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(0, 1), COMMANDS = Set("start", "drain"), MAX_COMMANDS = 2, MAX_FAILURES = 1, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: switch_drain invariant allTheRulesHold holds
// check: switch_drain temporal inTheEndTheWorkIsDone holds -- progress
// check: switch_drain invariant noDrainIsRunning violated -- witness: `big-orders` drains
// check: switch_drain invariant noDrainLeavesARecordForLater violated -- witness: a record that `orders` pushed after the drain was asked for stays in the buffer
// check: switch_drain invariant noNoticeGoesOnDownTheGraph violated -- witness: `orders` is switched off, `big-orders` waits, and `email` waits because `big-orders` waits

// The same chain. `email` is off at first, and the user starts it later. `orders` is stopped or started too.
module late_start {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(2), TARGETS = Set(0, 2), COMMANDS = Set("start", "stop"), MAX_COMMANDS = 2, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: late_start invariant allTheRulesHold holds
// check: late_start invariant noReaderStartsAfterItsSenderHasPushed violated -- witness: `email` starts after `big-orders` has pushed

// ---- A failure: `orders` (0) -> `big-orders` (1) -> `email` (2). `orders` or `big-orders` fails once, and recovers.
// A person can start one component that is in error.
module failure_chain {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 2,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(0, 1), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 1, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 1
  ).*
}
// check: failure_chain invariant allTheRulesHold holds
// check: failure_chain temporal inTheEndTheWorkIsDone holds -- progress
// check: failure_chain invariant noFailedComponentIsInError violated -- witness: `big-orders` fails, `orders` goes on, and `big-orders` is in error
// check: failure_chain invariant noRestartGoesOnDownTheGraph violated -- witness: a person starts `big-orders`, it restarts completely, and then `email`

// The same chain with room in every buffer for every change. `big-orders` can fail once. No reader can lose its place.
module failure_keeps_place {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 3, (1, 0) -> 3),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 1, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: failure_keeps_place invariant allTheRulesHold holds
// check: failure_keeps_place temporal inTheEndTheWorkIsDone holds -- progress
// check: failure_keeps_place invariant noComponentIsInError holds -- `big-orders` comes back and goes on from where it was
// check: failure_keeps_place invariant noReaderLosesItsPlace holds -- with room for every change no reader falls off
// check: failure_keeps_place invariant noReaderIsCalledSlow violated -- witness: a reader is at the oldest record of a full buffer before the last change is pushed

// ---- A restart of the process: `orders` (0) -> `big-orders` (1) -> `email` (2), which starts empty.
module process_restart {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(2), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set("stop", "drain"), MAX_COMMANDS = 1, MAX_FAILURES = 1, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
  // [M1] After the restart of the process, and before any push, no component is in error.
  val theRestartOfTheProcessEndsEveryError = not(w.used.restarts == 1 and PORTS.forall(p => end(w, p) == 0)) or w.off == Set()
  val noProcessCanRestartWhileAComponentIsInError = not(w.off != Set() and canRestartProcess(w))
}
// check: process_restart invariant allTheRulesHold holds
// check: process_restart temporal inTheEndTheWorkIsDone holds -- progress
// check: process_restart invariant noComponentRestartsCompletely holds -- by S3 no component starts again by itself: only the restart of the process begins the epochs again
// check: process_restart invariant theRestartOfTheProcessEndsEveryError holds
// check: process_restart invariant noComponentIsInError violated -- witness: `orders` goes on, and `big-orders` is in error
// check: process_restart invariant noProcessCanRestartWhileAComponentIsInError violated -- witness: a component is in error, and the process can restart

// ---- Two OUT ports: `orders` (0) has ports 0 and 1. `big-orders` (1) reads both, and `audit` (2) reads port 1.
// `orders` sends nothing to port 1 in its second step. Its third change has an earlier Source Time than its second.
module two_ports {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (0, 1, 1), (0, 1, 2)), SIZE = Map((0, 0) -> 2, (0, 1) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1, READ_AHEAD = 2,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 5, (0, 2) -> 6, (0, 3) -> 2), SKIPS = Set((0, 1, 2)),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
  // [C5] The count of late records is right. A `big-orders` that has processed all five records got the third change
  // after the second on both ports: two late records. An `audit` that has processed both records of port 1 got the
  // third change after the first: one late record.
  val theCountOfLateRecordsIsRight = and {
    w.steps.get(1) < 5 or w.lates.get(1) == 2,
    w.steps.get(2) < 2 or w.lates.get(2) == 1 }
  val bigOrdersNeverProcessesAllFiveRecords = w.steps.get(1) < 5
}
// check: two_ports invariant allTheRulesHold holds
// check: two_ports invariant theCountOfLateRecordsIsRight holds
// check: two_ports temporal inTheEndTheWorkIsDone holds -- progress
// check: two_ports invariant noJoinWaitsItsWindow holds -- two ports of one sender are one sender: the join never waits
// check: two_ports invariant bigOrdersNeverProcessesAllFiveRecords violated -- witness: `big-orders` keeps up and processes all five records
// check: two_ports invariant noRecordIsLate violated -- witness: the join keeps the order of `orders`, so its third change is late
// check: two_ports invariant noComponentSendsNothingForARecord violated -- witness: `orders` sends nothing to port 1 in its second step
// check: two_ports invariant noComponentIsInError violated -- witness: a reader loses its place on one port of `orders`, and is in error

// ---- Two senders and the switch: `left` (0) and `right` (1) feed `joined` (2). The user stops `left`, and starts it
// again. `left` can fail once.
module fanin_switch {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 2, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 4, (1, 1) -> 2, (1, 2) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(0), COMMANDS = Set("start", "stop"), MAX_COMMANDS = 2, MAX_FAILURES = 1, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: fanin_switch invariant allTheRulesHold holds
// check: fanin_switch temporal inTheEndTheWorkIsDone holds -- progress
// check: fanin_switch invariant noWaitingComponentLeavesARecordForLater violated -- witness: `left` is stopped, `joined` waits, and a later record of `right` stays in the buffer
// check: fanin_switch invariant noReaderThatWaitsIsAtTheEndOfAFullBuffer violated -- witness: `joined` waits for `left` and is at the oldest record of the full buffer of `right`, and the graph does not call it slow
// check: fanin_switch invariant noWaitingComponentIsInError violated -- witness: `joined` waits for `left`, `right` goes on, and `joined` is in error
// check: fanin_switch invariant noComponentRestartsCompletely holds -- by S3 `joined` stays in error: no person starts it

// The same graph. The user asks `joined` to drain and stop, and starts it again.
module fanin_drain {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 2, (1, 0) -> 2),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 2, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 4, (1, 1) -> 2, (1, 2) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(2), COMMANDS = Set("start", "drain"), MAX_COMMANDS = 2, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: fanin_drain invariant allTheRulesHold holds
// check: fanin_drain temporal inTheEndTheWorkIsDone holds -- progress
// check: fanin_drain invariant noComponentIsInError holds -- each buffer has room for every change of its source
// check: fanin_drain invariant noDrainLeavesARecordForLater violated -- witness: a record that came after the drain was asked for stays in the buffer

// ---- A component that starts empty in the middle: `orders` (0) -> `big-orders` (1), which starts empty -> `email` (2),
// which loads from `big-orders`. `big-orders` can fail once. A person can start one component that is in error.
module empty_middle {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(1), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 1, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 1
  ).*
}
// check: empty_middle invariant allTheRulesHold holds
// check: empty_middle temporal inTheEndTheWorkIsDone holds -- progress
// check: empty_middle invariant noComponentRestartsCompletely violated -- witness: `big-orders` is in error, a person starts it, and it starts empty again

// The same chain. `big-orders` starts from a bootstrap provider.
module provider_middle {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(1), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 1, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 1
  ).*
}
// check: provider_middle invariant allTheRulesHold holds
// check: provider_middle temporal inTheEndTheWorkIsDone holds -- progress
// check: provider_middle invariant noComponentRestartsCompletely violated -- witness: `big-orders` is in error, a person starts it, and it loads from its provider again

// ---- The check before a push (S9): the fan-out again. `orders` and `big-orders` check before each push, and make the
// buffer one larger when the push would make a reader lose its place.
module grow_before_push {
  import mcg(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(0, 1), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ).*
}
// check: grow_before_push invariant allTheRulesHold holds
// check: grow_before_push temporal inTheEndTheWorkIsDone holds -- progress
// check: grow_before_push invariant noComponentIsInError holds -- by S9 a sender that makes its buffer larger first loses no reader
// check: grow_before_push invariant noReaderLosesItsPlace holds
// check: grow_before_push invariant noBufferChangesItsSize violated -- witness: `orders` makes its buffer larger before a push

// ---- The size of a buffer (S8): `orders` (0) -> `big-orders` (1) -> `email` (2). The buffers have room for every change.
// A component can give a buffer the size of one record or of four, twice in all.
module resize {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 3, (1, 0) -> 3),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(1, 4), MAX_RESIZES = 2, MAX_STARTS = 0
  ).*
}
// check: resize invariant allTheRulesHold holds
// check: resize temporal inTheEndTheWorkIsDone holds -- progress
// check: resize invariant noComponentRestartsCompletely holds -- by S3 and S8 a reader that a reduce moved off stays in error
// check: resize invariant noBufferChangesItsSize violated -- witness: a component changes the size of a buffer
// check: resize invariant noComponentIsInError violated -- witness: a buffer is made smaller, and a reader is in error

// The same chain. `orders` and `big-orders` also check before each push (S9), so no push takes the place of a reader.
// A component can give a buffer the size of one record, once: only that reduce can take a place.
module reduce {
  import mcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 3, (1, 0) -> 3),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 3, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2, (0, 3) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(0, 1), SIZES = Set(1), MAX_RESIZES = 1, MAX_STARTS = 1
  ).*
}
// check: reduce invariant allTheRulesHold holds
// check: reduce temporal inTheEndTheWorkIsDone holds -- progress
// check: reduce invariant noComponentIsInError violated -- witness: a reduce leaves the buffer over its size, the oldest records go, and the reader that had not processed them is in error
// check: reduce invariant noComponentRestartsCompletely violated -- witness: a person starts the reader that the reduce moved off, and it restarts completely
