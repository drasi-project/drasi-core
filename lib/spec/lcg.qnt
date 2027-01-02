// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// The lcg: the logged computation graph. How change data flows between the
// components of one graph when the graph logs all of it to `disk`.
//
// This model states a design. It was written from the rules of the design, and
// not from the code. DrasiLib follows it, and differs from it in places (see
// "Where DrasiLib differs today"). `mcg.qnt` states the same design for a
// graph that logs none of its data. Its header lists the rules of a component
// (C, S, B, F and A1 to A13), gives the words of the rules, and says what the
// shared part has and what it leaves out.
//
// A component is usable in the mcg and in the lcg, so the rules of a
// component are the same text here and in `mcg.qnt`: the shared part, between
// two marked lines. A change to it is made in both files.
//
// The rules of the logged graph. A rule that begins with A completes the rule
// that it names. The comment of each check names, in brackets, the rules that
// the check tests.
// - L1. The logged graph (lcg) has one line of writes. Each step of a
//   component goes to `disk` whole: its state, its positions and what it
//   sent. Steps reach `disk` in the order they happened.
// - L2. How far ahead. One setting counts steps: `disk` may be that many
//   steps behind the graph. At zero every step is stored as it happens.
// - L3. The two edges wait for `disk`. A source answers "accepted" for a
//   change only when `disk` has it. A reaction is given a record only when
//   `disk` has it.
// - L4. After a crash the graph is as `disk` has it: an earlier moment of the
//   whole graph, never a half. Each component goes on from there.
// - L5. Only by definition. A logged graph refuses a component that the host
//   hands over as an object.
// - L6. A sender drops only what `disk` has. A push at a full buffer drops
//   the oldest record (S3), and a reduce drops the oldest records (S8). In a
//   logged graph a push or a reduce that would drop a record that `disk` does
//   not have waits for `disk`. So a sender can be ahead of `disk` by as many
//   records as its buffer holds, and no more. A reader loses its place only
//   for a record that `disk` has. A sender still never waits for a reader.
// - A14, for L1. Every other change of a logged graph goes through the same
//   line of writes: a command of the user, a start, a complete restart, a
//   change of the size of a buffer (S8). What a component has read and not
//   processed, its waiting and its failure are not stored.
// - A15, for L3. A reaction takes its position in a sender's buffer, and the
//   state of a sender, only when `disk` has every step of that sender. So the
//   starting data of a reaction waits for `disk` too.
// - A16, for L4. A crash begins no new epoch. A record that is made again has
//   the id of the record that was lost, and the lost record was given to no
//   reaction. The outside pushes again each change whose push `disk` does not
//   have. A component that had not finished its load begins it again.
//
// What this model adds
// - L1. One line of writes. A step of a component goes onto the line whole,
//   and the line reaches `disk` in order.
// - L2. `disk` may be AHEAD steps behind the graph. A step that would make
//   it more waits for `disk`.
// - L3. A source answers "accepted" for a change only when `disk` has it. A
//   reaction is given a record only when `disk` has it.
// - L4. A crash at any moment. The graph is then as `disk` has it, and each
//   component goes on from there. A reader that was in error is in error
//   still, and each buffer has the size that `disk` has for it.
// - L6. A push or a reduce that would drop a record that `disk` does not have
//   waits for `disk`.
// - A14. A start by a person and a change of the size of a buffer go onto
//   the line of writes.
//
// What it leaves out, beyond what `mcg.qnt` leaves out
// - L5: a logged graph refuses a component that is handed over as an object.
// - What `disk` is made of. `disk` is the whole graph as it was after an
//   earlier step.
//
// The example: `orders` is a source. `big-orders` reads `orders`. `email`
// and `audit` are reactions. `disk` is the store.
//
// What DrasiLib has today. Read in the code on 2027-01-01. The flow core follows
// these rules: each action of this model is one method of `Flow`
// (graph-flow/src/flow.rs), in a flow with the line of writes (`Flow::logged`;
// `Logged`, graph-flow/src/log.rs), and runs of this model replay on it
// (graph-flow/tests/flow/replay.rs). The runner gives each write to the log of
// the store and holds back what has to wait for it (graph-runner/src/line.rs;
// L1 to L3, L6), and the graph begins with what that log has (L4;
// lib/src/graph/engine/controller/data_flow/logged.rs). A store on RocksDB can
// keep such a log (components/state-stores/rocksdb/src/graph_log.rs). A
// definition asks for a logged graph with `graph`, and the setting of L2 is
// `stepsBehind` (`GraphEntry`, components/contracts/src/definition/entries.rs).
// It is refused with an object of the program in it (L5;
// lib/src/definition/compile/whole_graph.rs).
//
// Where DrasiLib differs today. The header of `mcg.qnt` lists the differences for
// the rules of a component. For the logged graph nothing is known. Read in the
// code on 2027-01-01.
//
// Bounds: the instances have at most four components and two changes of a
// source, `disk` at most three steps behind, and at most one command, one
// failure, one crash, one start by a person and one change of the size of a
// buffer.
module lcg {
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

  // ==== The rules of the logged graph only
  const AHEAD: int                            // L2: how many steps `disk` may be behind the graph
  const REACTIONS: Set[int]                   // L3: the components that are given a record only when `disk` has it

  var disk: World                             // L1, L4: the graph as `disk` has it: the whole graph after an earlier step
  var line: List[World]                       // L1: the line of writes: the graph after each step that `disk` does not have yet, in order
  var accepted: int -> int                    // L3: how many changes of each source were answered "accepted"
  var notes: Set[str]                         // for the checks only: "undone": a crash has taken a step back. "early" and "unstored": see below

  // L3: `disk` has the record with this number on the port, of the present epoch of its component.
  pure def has(d: World, x: World, p: Port, n: int): bool = d.epoch.get(p._1) == x.epoch.get(p._1) and n <= end(d, p)
  // L3: a reaction is given the next record of an IN port only when `disk` has that record.
  def mayTake(k: Conn): bool = not(REACTIONS.contains(k._3)) or has(disk, w, portOf(k), w.read.get(k) + 1)
  // A15: `disk` has every step of this sender: its epoch, its steps, its starting data and the ends of its buffers.
  def diskHasAllOf(s: int): bool = and {
    disk.epoch.get(s) == w.epoch.get(s), disk.steps.get(s) == w.steps.get(s), disk.phase.get(s) == w.phase.get(s),
    portsOf(s).forall(p => end(disk, p) == end(w, p)) }
  // A15: a reaction takes its position in a sender's buffer, and the state of a sender, only when `disk` has every step
  // of that sender.
  def mayTakeItsPlace(r: int): bool = not(REACTIONS.contains(r)) or sendersOf(r).forall(s => diskHasAllOf(s))
  // For the checks only: a reaction takes its position or the state of a sender, and `disk` does not have that sender as it is.
  def aheadOfDisk(r: int): bool = REACTIONS.contains(r) and sendersOf(r).exists(s => or {
    disk.epoch.get(s) != w.epoch.get(s), disk.steps.get(s) != w.steps.get(s), disk.phase.get(s) != w.phase.get(s) })
  def noting(n: str, yes: bool): Set[str] = if (yes) notes.union(Set(n)) else notes
  // L6: the next step of the component pushes onto this port, the push would drop the oldest record of the buffer (S3:
  // the buffer is full; S9: the component does not make it larger first), and `disk` does not have that record.
  def aPushWouldDropWhatDiskLacks(p: Port): bool = and {
    not(SKIPS.contains((p._1, p._2, w.steps.get(p._1) + 1))),
    full(w, p), not(GROWS.contains(p._1) and wouldLose(w, p) != Set()),
    not(has(disk, w, p, w.base.get(p) + 1)) }
  // L6: the next step of the component waits for `disk`.
  def waitsForDiskToPush(c: int): bool = portsOf(c).exists(p => aPushWouldDropWhatDiskLacks(p))
  // L6, S8: a reduce of the buffer to n records would drop a record that `disk` does not have.
  def aReduceWouldDropWhatDiskLacks(p: Port, n: int): bool = {
    val len = w.buf.get(p).length()
    len > n and not(has(disk, w, p, w.base.get(p) + len - n))
  }
  // For the checks only: the step moves a reader off a buffer, and `disk` does not have the first record that the
  // reader had not processed.
  def losesWhatDiskLacks(x: World): bool =
    x.off.exclude(w.off).exists(k => not(has(disk, w, portOf(k), w.done.get(k) + 1)))

  // L1, L2: a step goes onto the line of writes, whole. With AHEAD steps on the line it waits for `disk`.
  // At zero it is stored as it happens.
  // A14, C5: how long a record has been in its buffer is a part of the waiting of the join. It is not stored: a
  // record that comes back from `disk` has been there for no tick, and its window counts from when the join works again.
  pure def unaged(x: World): World =
    { ...x, buf: PORTS.mapBy(p => x.buf.get(p).foldl([], (a, rec) => a.append({ ...rec, age: 0 }))) }
  action logged(x: World, n: Set[str]): bool =
    if (AHEAD == 0) all { w' = x, disk' = unaged(x), line' = line, accepted' = accepted, notes' = n }
    else all { line.length() < AHEAD, w' = x, disk' = disk, line' = line.append(unaged(x)), accepted' = accepted, notes' = n }
  // A14: what is not stored: what a component has read and not processed, its waiting and its failure.
  action inMemory(x: World, n: Set[str]): bool = all { w' = x, disk' = disk, line' = line, accepted' = accepted, notes' = n }

  // L4: the graph as it comes back from `disk` after a crash. A16: a component that had not finished its load begins
  // it again. No component has failed or waits. Graph Time is not turned back. The crash begins no new epoch.
  pure def awake(x: World, d: World): World = {
    val a = ALL.filter(c => d.phase.get(c) == "Loading").fold(d, (y, c) => unplaced(y, c))
    val b = ALL.fold(a, (y, c) => givenBack(y, c))
    val z = settled({ ...b, now: x.now, failed: Set(), leaves: Set(), mode: ALL.mapBy(c => "Working"), broke: x.broke,
                      used: { ...x.used, restarts: x.used.restarts + 1 } })
    { ...z, since: ALL.mapBy(c => if (normal(z, c)) -1 else z.since.get(c)) }
  }

  // ---- The steps
  action init = all { w' = FIRST, disk' = FIRST, line' = [], accepted' = ALL.mapBy(c => 0), notes' = Set() }
  // L6: a step whose push would drop a record that `disk` does not have waits for `disk`.
  action create = {
    nondet c = ALL.oneOf()
    all { canCreate(w, c), not(waitsForDiskToPush(c)),
          logged(after(w, created(w, c)), noting("unstored", losesWhatDiskLacks(after(w, created(w, c))))) }
  }
  action take = { nondet k = CONNECTIONS.oneOf() all { canTake(w, k), mayTake(k), inMemory(after(w, taken(w, k)), notes) } }
  action process = {
    nondet c = ALL.oneOf()
    all { canProcess(w, c), not(waitsForDiskToPush(c)),
          logged(after(w, processed(w, c)), noting("unstored", losesWhatDiskLacks(after(w, processed(w, c))))) }
  }
  action hold = { nondet c = ALL.oneOf() all { canHold(w, c), inMemory(after(w, held(w, c)), notes) } }
  action begin = {
    nondet c = ALL.oneOf()
    all { canBegin(w, c), mayTakeItsPlace(c), logged(after(w, begun(w, c)), noting("early", aheadOfDisk(c))) }
  }
  action openStreams = {
    nondet c = ALL.oneOf()
    all { canOpen(w, c), not(fromInputs(c)) or mayTakeItsPlace(c),
          inMemory(after(w, opened(w, c)), noting("early", fromInputs(c) and aheadOfDisk(c))) }
  }
  action finishLoad = {
    nondet c = ALL.oneOf()
    all { canFinishLoad(w, c), not(FROM_PROVIDER.contains(c)) or mayTakeItsPlace(c),
          logged(after(w, loaded(w, c)), noting("early", FROM_PROVIDER.contains(c) and aheadOfDisk(c))) }
  }
  action restart = { nondet c = ALL.oneOf() all { canRestart(w, c), logged(after(w, restarted(w, c)), notes) } }
  action finishDrain = { nondet c = ALL.oneOf() all { canFinishDrain(w, c), logged(after(w, drained(w, c)), notes) } }
  action recover = { nondet c = ALL.oneOf() all { canRecover(w, c), inMemory(after(w, recovered(w, c)), notes) } }
  action tick = all { canTick(w), inMemory(ticked(w), notes) }
  action command = {
    nondet c = ALL.oneOf()
    nondet what = Set("start", "stop", "drain").oneOf()
    all { canCommand(w, c, what), logged(after(w, commanded(w, c, what)), notes) }
  }
  action failure = { nondet c = ALL.oneOf() all { canFail(w, c), inMemory(after(w, broken(w, c)), notes) } }
  // S3, A14: a person starts a component that is in error. The start goes onto the line of writes.
  action startAgain = { nondet c = ALL.oneOf() all { canStartAgain(w, c), logged(after(w, startedAgain(w, c)), notes) } }
  // S8, A14: a component makes one of its buffers larger or smaller. The change goes onto the line of writes.
  // L6: a reduce that would drop a record that `disk` does not have waits for `disk`.
  action resize = {
    nondet p = PORTS.oneOf()
    nondet n = SIZES.union(Set(0)).oneOf()      // zero is no size of SIZES: it stands for no choice where SIZES is empty
    all { canResize(w, p, n), not(aReduceWouldDropWhatDiskLacks(p, n)),
          logged(after(w, resized(w, p, n)), noting("unstored", losesWhatDiskLacks(after(w, resized(w, p, n))))) }
  }
  // L1: the oldest step on the line of writes reaches `disk`.
  action store = all { line != [], w' = w, disk' = line[0], line' = line.tail(), accepted' = accepted, notes' = notes }
  // L3: the source answers "accepted" for its next change, which `disk` has.
  action accept = {
    nondet c = ALL.oneOf()
    all { isSource(c), accepted.get(c) < disk.made.get(c),
          w' = w, disk' = disk, line' = line, accepted' = accepted.setBy(c, n => n + 1), notes' = notes }
  }
  // L4: the process ends at any moment, and starts again. The steps on the line of writes are gone.
  action crash = {
    val y = awake(w, disk)
    all { w.used.restarts < MAX_RESTARTS, w' = y, disk' = y, line' = [], accepted' = accepted, notes' = noting("undone", line != []) }
  }
  action step = any {
    create, take, process, hold, begin, openStreams, finishLoad, restart, finishDrain, recover, tick,
    command, failure, startAgain, resize, store, accept, crash,
  }

  // ---- The checks of the logged graph
  pure def latest(d: World, l: List[World]): World = if (l == []) d else l[l.length() - 1]
  // [L1, A14] The line of writes holds, in order, every step that `disk` does not have yet. Its last step is the graph
  // as it is now: the same steps, epochs, switches, buffer ends and buffer sizes, the same readers in error, and for
  // each component that has its starting data the same positions.
  val theLineOfWritesHoldsEveryStepInOrder = {
    val moments = [disk].concat(line).append(w)
    val last = latest(disk, line)
    and {
      moments.indices().forall(i => i == 0 or ALL.forall(c => and {
        moments[i - 1].made.get(c) <= moments[i].made.get(c), moments[i - 1].epoch.get(c) <= moments[i].epoch.get(c) })),
      ALL.forall(c => and {
        last.made.get(c) == w.made.get(c), last.steps.get(c) == w.steps.get(c),
        last.epoch.get(c) == w.epoch.get(c), last.flow.get(c) == w.flow.get(c) }),
      PORTS.forall(p => end(last, p) == end(w, p) and last.size.get(p) == w.size.get(p)),
      last.off == w.off,
      ALL.forall(c => and {
        (last.phase.get(c) == "Ready") == (w.phase.get(c) == "Ready"),
        w.phase.get(c) != "Ready" or inputsOf(c).forall(k => and {
          last.placed.contains(k) == w.placed.contains(k), last.lost.contains(k) == w.lost.contains(k),
          last.done.get(k) == w.done.get(k) }) }),
    }
  }
  // [L2] `disk` is never more than AHEAD steps behind the graph.
  val diskIsNeverMoreThanAheadStepsBehind = line.length() <= AHEAD
  // [L3] A source answers "accepted" for a change only when `disk` has it.
  val aChangeIsAcceptedOnlyWhenDiskHasIt = ALL.forall(c => accepted.get(c) <= disk.made.get(c))
  // [L3, A15] A reaction is given a record only when `disk` has it. It takes its position, and the state of a sender,
  // only when `disk` has every step of that sender.
  val aReactionIsGivenOnlyWhatDiskHas = not(notes.contains("early")) and REACTIONS.forall(r => inputsOf(r).forall(k =>
    not(w.placed.contains(k)) or has(disk, w, portOf(k), w.read.get(k))))
  // [L6] A push or a reduce drops only what `disk` has: no reader loses its place for a record that `disk` does not
  // have.
  val aReaderLosesItsPlaceOnlyForWhatDiskHas = not(notes.contains("unstored"))
  // [L4, A16] A crash takes back no change that was answered "accepted".
  val noAcceptedChangeIsTakenBack = ALL.forall(c => accepted.get(c) <= w.made.get(c))
  pure def allAccepted(x: World, a: int -> int): bool = ALL.forall(c => not(isSource(c)) or a.get(c) == x.made.get(c))
  // [S1, S2, S3, B1, B2, B3, B5, B6, F2, L1, L3, L4] Whenever nothing more can happen by itself, `disk` has every step, every
  // change that a source pushed is answered "accepted", every source whose switch is on has pushed all its changes, and
  // every component whose whole upstream is switched on has its starting data and has processed everything. No drain
  // is still running.
  val whenNothingMoreCanHappenTheWorkIsDone =
    busy(w) or line != [] or not(allAccepted(disk, accepted)) or (workIsDone(w) and allAccepted(w, accepted))
  // [L1, L3, L4] The same as a statement about time: in the end the work is done and `disk` has it, after a crash too.
  temporal inTheEndTheWorkIsDone = weakFair(step, (w, disk, line, accepted, notes)) implies
    eventually(always(workIsDone(w) and line == [] and allAccepted(w, accepted)))

  // [L4] Every check that must hold in every state, together. They hold after a crash too: the graph that comes back
  // from `disk` is a whole graph, never a half.
  val allTheRulesHold = and {
    theSharedRulesHold, theLineOfWritesHoldsEveryStepInOrder, diskIsNeverMoreThanAheadStepsBehind,
    aChangeIsAcceptedOnlyWhenDiskHasIt, aReactionIsGivenOnlyWhatDiskHas, aReaderLosesItsPlaceOnlyForWhatDiskHas,
    noAcceptedChangeIsTakenBack, whenNothingMoreCanHappenTheWorkIsDone,
  }

  // Witnesses. Each says that something never happens, and is expected to be violated: the model can do it.
  val noStepWaitsForDisk = AHEAD == 0 or line.length() < AHEAD
  val noReactionWaitsForDisk = REACTIONS.forall(r => inputsOf(r).forall(k =>
    not(unread(w, k)) or has(disk, w, portOf(k), w.read.get(k) + 1)))
  val noCrashTakesAStepBack = not(notes.contains("undone"))
  val noComponentWaitsForASender = ALL.forall(c => w.mode.get(c) != "Held")
  val noReaderLosesItsPlace = w.lost == Set()
  val noComponentIsInError = w.off == Set()
  val noComponentRestartsCompletely = ALL.forall(c => w.epoch.get(c) == 0)
  val noBufferChangesItsSize = PORTS.forall(p => w.size.get(p) == SIZE.get(p))
  // L6: a component can take its next step, and it waits for `disk` because its push would drop a record that `disk`
  // does not have. The same for a reduce.
  val noPushWaitsForDisk = ALL.forall(c => not((canCreate(w, c) or canProcess(w, c)) and waitsForDiskToPush(c)))
  val noReduceWaitsForDisk = PORTS.forall(p => SIZES.forall(n => not(canResize(w, p, n) and aReduceWouldDropWhatDiskLacks(p, n))))
}

// ---- A chain: `orders` (0) -> `big-orders` (1) -> `email` (2), a reaction. `disk` may be one step behind. One crash.
// `big-orders` sends nothing for the first record that it processes.
module logged_chain {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set((1, 0, 1)),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 1, REACTIONS = Set(2)
  ).*
}
// check: logged_chain invariant allTheRulesHold holds
// check: logged_chain temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_chain invariant noStepWaitsForDisk violated -- witness: a step waits because `disk` is one step behind
// check: logged_chain invariant noReactionWaitsForDisk violated -- witness: `email` is not given a record that `disk` does not have yet
// check: logged_chain invariant noCrashTakesAStepBack violated -- witness: a crash takes back the step that `disk` did not have

// The same chain with AHEAD at zero: every step is stored as it happens.
module logged_chain_zero {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 0, REACTIONS = Set(2)
  ).*
}
// check: logged_chain_zero invariant allTheRulesHold holds
// check: logged_chain_zero temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_chain_zero invariant noCrashTakesAStepBack holds -- at zero a crash takes no step back
// check: logged_chain_zero invariant noStepWaitsForDisk holds
// check: logged_chain_zero invariant noReactionWaitsForDisk holds

// ---- A slow reader: `orders` (0) -> `big-orders` (1) -> `email` (3), and `audit` (2) reads `orders`. Both ends are reactions.
// No person starts a component.
module logged_fanout {
  import lcg(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 1, REACTIONS = Set(2, 3)
  ).*
}
// check: logged_fanout invariant allTheRulesHold holds
// check: logged_fanout temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_fanout invariant noComponentRestartsCompletely holds -- by S3 the graph never starts a reader that is in error again by itself
// check: logged_fanout invariant noComponentIsInError violated -- witness: `orders` goes on at its full buffer, and a reader that is slower is in error
// check: logged_fanout invariant noComponentWaitsForASender violated -- witness: `email` waits because `big-orders` is in error

// ---- The three ways to start, and a crash: `big-orders` (1) from its inputs, `audit` (2) empty, `email` (3) from a provider.
// `disk` may be two steps behind.
module logged_starts {
  import lcg(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (0, 0, 3)), SIZE = Map((0, 0) -> 2),
    NO_BOOTSTRAP = Set(2), FROM_PROVIDER = Set(3), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 2, REACTIONS = Set(2, 3)
  ).*
}
// check: logged_starts invariant allTheRulesHold holds
// check: logged_starts invariant noComponentIsInError holds -- the buffer of `orders` has room for both changes
// check: logged_starts invariant noCrashTakesAStepBack violated -- witness: a crash takes a step back

// ---- The switch and a crash: `orders` (0) -> `big-orders` (1) -> `email` (2). One command to `big-orders` or to `email`,
// and one crash.
module logged_switch {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1, 2), COMMANDS = Set("stop", "drain"), MAX_COMMANDS = 1, MAX_FAILURES = 0, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 1, REACTIONS = Set(2)
  ).*
  // F2, A12: a component drains, and one of its senders has ceased.
  val noDrainRunsBehindASenderThatCeased = ALL.forall(c => not(w.flow.get(c) == "Draining" and senderCeased(w, c)))
}
// check: logged_switch invariant allTheRulesHold holds
// check: logged_switch invariant noDrainRunsBehindASenderThatCeased violated -- witness: `email` drains while `big-orders` is in error
// check: logged_switch invariant noReaderLosesItsPlace violated -- witness: `big-orders` is stopped, `orders` goes on, and `big-orders` loses its place and is in error

// ---- A failure and a crash: `orders` (0) -> `big-orders` (1) -> `email` (2). `big-orders` fails once. One crash.
// A person can start one component that is in error.
module logged_failure {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 1, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 1,
    AHEAD = 1, REACTIONS = Set(2)
  ).*
}
// check: logged_failure invariant allTheRulesHold holds
// check: logged_failure temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_failure invariant noComponentRestartsCompletely violated -- witness: `big-orders` is in error, a person starts it, and it restarts completely

// ---- Two senders and a crash: `left` (0) and `right` (1) -> `joined` (2), a reaction. `joined` can fail once, so it can
// lose its place and be in error.
module logged_fanin {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1, READ_AHEAD = 1,
    CHANGES = Map(0 -> 1, 1 -> 2, 2 -> 0), TIME = Map((0, 1) -> 2, (1, 1) -> 1, (1, 2) -> 3), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(2), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 1, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 1, REACTIONS = Set(2)
  ).*
}
// check: logged_fanin invariant allTheRulesHold holds
// check: logged_fanin temporal inTheEndTheWorkIsDone holds -- progress

// ---- The size of a buffer and a crash (S8, A14): `orders` (0) -> `big-orders` (1) -> `email` (2), a reaction. The buffers
// have room for both changes. A component can give a buffer the size of one record, once. One crash.
module logged_resize {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 2, (1, 0) -> 2),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 1,
    GROWS = Set(), SIZES = Set(1), MAX_RESIZES = 1, MAX_STARTS = 0,
    AHEAD = 1, REACTIONS = Set(2)
  ).*
  // L4, A14: after a crash a buffer has its first size again, and its component had changed it.
  val noCrashTakesAChangeOfSizeBack = not(w.used.restarts == 1 and w.used.resizes == 1 and noBufferChangesItsSize)
}
// check: logged_resize invariant allTheRulesHold holds
// check: logged_resize temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_resize invariant noBufferChangesItsSize violated -- witness: a component makes a buffer smaller
// check: logged_resize invariant noComponentIsInError violated -- witness: a buffer is made smaller, and a reader is in error
// check: logged_resize invariant noCrashTakesAChangeOfSizeBack violated -- witness: a crash takes back the change of size that `disk` did not have

// ---- A reaction and a small buffer: `orders` (0) -> `email` (1), a reaction. The buffer holds one record, and `disk`
// may be two steps behind. L6: `orders` does not push its second record before `disk` has the first.
module logged_reaction_behind {
  import lcg(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = 2, REACTIONS = Set(1)
  ).*
}
// check: logged_reaction_behind invariant allTheRulesHold holds
// check: logged_reaction_behind temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_reaction_behind invariant noPushWaitsForDisk violated -- witness: `orders` waits for `disk` before its second push
// check: logged_reaction_behind invariant noComponentIsInError violated -- witness: `email` is slow, and it loses its place for a record that `disk` has

// ---- A reduce and a slow `disk`: `orders` (0) -> `email` (1), a reaction. The buffer holds two records, `orders` can
// make it one record, and `disk` may be three steps behind. L6: the reduce does not drop a record before `disk` has it.
module logged_reduce_behind {
  import lcg(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 2),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 1,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(1), MAX_RESIZES = 1, MAX_STARTS = 0,
    AHEAD = 3, REACTIONS = Set(1)
  ).*
}
// check: logged_reduce_behind invariant allTheRulesHold holds
// check: logged_reduce_behind temporal inTheEndTheWorkIsDone holds -- progress
// check: logged_reduce_behind invariant noReduceWaitsForDisk violated -- witness: `orders` waits for `disk` before it makes its buffer smaller
// check: logged_reduce_behind invariant noComponentIsInError violated -- witness: the buffer is made smaller, and `email` loses its place for a record that `disk` has
