// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// Catch-up of returning subscribers: edge switching, skip records, re-reads,
// port-view pins and catch-up from history.
//
// What it covers. A producer numbers its changes 1, 2, 3, ... in its order.
// Each relay or subscriber has one input edge, from a producer or from a
// stateless relay. While a subscriber is stopped or being replaced, its edge
// is switched off and records what it skipped. When the subscriber starts,
// its edge is switched on and the subscriber is caught up:
// - from a producer that declares re-reads, by a re-read: the edge waits, its
//   subscriber pins the producer's port view, and the producer reads its
//   stream again after the pin;
// - from a producer whose paired provider catches up from history, by a
//   replay of the producer's changes after the subscriber's saved position.
// A process restart loses everything held in memory: edge switches, skip
// records, pins, pipes and the producers' reading positions. The producers'
// histories, the subscribers' saved positions and state, the retained history
// and the port view's stored confirmation survive it.
//
// DrasiLib symbols (paths under lib/src/graph unless noted):
// - engine/edge_delivery.rs: EdgeDelivery's switch, admit, decide,
//   delivered and record_skip (the skip record, the repeat filter, the
//   re-read wait and the subscription/start marker), abandon_reread and
//   inherit_skipped;
// - engine/port_progress.rs: the port view's confirmation, Pin::settle,
//   request_reread, pinned_targets and record_start;
// - recovery/source_progress.rs: QuerySourceProgress::port_view;
// - drasi_contracts::ComponentDescription::rereads and
//   BootstrapCoordination::catch_up, which a producer declares;
// - lib/docs/computation-graph-maintainers-guide.md: "Producer port views",
//   "Volatile edges switch with their subscriber" and "Catch-up requests".
//
// Abstractions.
// - A relay derives one change from each input change, with its position.
// - A subscriber's committed state is its saved position plus two flags:
//   whether it ever applied a change after a gap (silentGap), and whether it
//   failed explicitly (SourceResetRequired or ResetRequired). A gap without a
//   failure is silent data loss.
// - A subscriber stops or is replaced only at a drained boundary, with an
//   empty pipe. A relay or subscriber starts only while its upstream runs.
// - A direct subscriber without committed progress takes a snapshot when it
//   starts, which covers the producer's history so far. The snapshot and
//   handover protocol itself is not modeled.
// - The port view is stored, so after a restart the producer starts at once
//   after its stored confirmation. A pin settles at once. A running
//   subscriber holds the producer's history from its saved position, and
//   from the beginning until it saves one (the conservative reading).
// - The re-read check is answered from the retained history. A producer's
//   history limit is abstracted: it may release any position it emitted
//   that no running subscriber or pin holds.
// - Not modeled: a subscriber that returns behind a running relay (the
//   relay's pass-through of a re-read, open_replay). Relay instances restart
//   only the relay.
//
// Behavior switches:
// - CATCH_UP_FROM_SAVED_POSITION: CW-121 option (a), made precise. A
//   returning subscriber's saved position, not its edge's skip record,
//   decides its catch-up: it waits for a re-read whenever it is behind what
//   the producer emitted, only a re-read that reaches back to its first
//   missing position ends the wait, and that re-read needs no start marker.
// - REFUSE_REREAD_CATCH_UP: CW-121 option (b). A returning subscriber that
//   is behind a re-reading producer is answered PositionUnavailable and
//   fails or resets explicitly.
// - PERSIST_SKIP_RECORDS: CW-121 option (c). The edges' skip records
//   survive a process restart.
// - REREAD_FROM_START and FAIL_ON_ABANDONED_REREAD: the full and the minimum
//   fix of CW-122.
// - INSTALL_BEFORE_REMOVE: the CW-123 proposal.
// The entries are in lib/docs/computation-graph-remaining-work.md.
//
// Bounds: MAX_POSITION changes per producer, MAX_STOPS stops, MAX_CRASHES
// process restarts and MAX_REPLACEMENTS replacements. WARM_START starts with
// one change already written, emitted and saved everywhere, as the
// randomised subscription test does, so no subscriber needs a snapshot.

module catch_up {
  // One change on an edge, with the start marker it carries (0: none).
  type Change = { pos: int, marker: int }

  type Edge = {
    present: bool,       // installed in the graph
    on: bool,            // switched on: its subscriber is starting or running
    queue: List[Change], // the in-memory pipe's contents
    delivered: int,      // the last position delivered (high_water; 0: none)
    skipFirst: int,      // the positions skipped while off (skipped; 0: none)
    skipLast: int,
    resumed: bool,       // switched back on with changes skipped: a start marker is due
    awaiting: bool,      // waits for the producer's re-read
    awaitedFirst: int,   // the positions skipped while waiting (awaited; 0: none)
    awaitedLast: int,
    pin: int,            // the position its subscriber pins (-1: none)
    pinApplied: bool,    // the producer has re-read after the pin
    waitTo: int,         // CATCH_UP_FROM_SAVED_POSITION: a re-read position at or before it ends the wait (0: none)
  }

  type Producer = {
    history: int,      // durable: the last position written to its stream
    retainedFrom: int, // durable: the oldest position it still retains
    confirmed: int,    // durable: the port view's stored confirmation (0: none)
    on: bool,
    reading: int,      // the next position it emits
    cursor: int,       // the highest position emitted in this process
    startedAfter: int, // the confirmation this activation started after (0: none)
  }

  type Node = {
    saved: int,      // durable (subscriber): committed input position on its path (0: none)
    silentGap: bool, // durable (subscriber): applied a change after a gap, with no error
    failed: bool,    // durable (subscriber): failed explicitly
    wanted: bool,    // durable: started by the definition or the user
    running: bool,
    replacing: bool,
    edge: Edge,      // its input edge
  }

  const PRODUCERS: Set[str]
  // Producers that declare rereads; they also have an ordering rule. The
  // others catch subscribers up from history and have no ordering rule.
  const REREADS: Set[str]
  const RELAYS: Set[str]
  // Subscribers that commit their input progress.
  const SUBSCRIBERS: Set[str]
  // Each relay's and subscriber's upstream: a producer, or a relay.
  const INPUT: str -> str
  const STOPPABLE: Set[str]
  const REPLACEABLE: Set[str]
  const MAX_POSITION: int
  const MAX_STOPS: int
  const MAX_CRASHES: int
  const MAX_REPLACEMENTS: int
  const RELEASE_HISTORY: bool
  const CATCH_UP_FROM_SAVED_POSITION: bool
  const REREAD_FROM_START: bool
  const FAIL_ON_ABANDONED_REREAD: bool
  const INSTALL_BEFORE_REMOVE: bool
  const REFUSE_REREAD_CATCH_UP: bool
  const PERSIST_SKIP_RECORDS: bool
  const WARM_START: bool

  var producers: str -> Producer
  var nodes: str -> Node
  var alive: bool
  var stops: int
  var crashes: int
  var replacements: int

  pure def imax(a: int, b: int): int = if (a > b) a else b
  pure def imin(a: int, b: int): int = if (a < b) a else b
  // Above every position: the minimum of an empty set. Callers check for
  // emptiness first.
  pure val ABOVE_ALL = 1000000
  pure def setMin(s: Set[int]): int = s.fold(ABOVE_ALL, (low, x) => imin(low, x))

  pure val FRESH_EDGE: Edge = {
    present: true, on: false, queue: List(), delivered: 0, skipFirst: 0, skipLast: 0,
    resumed: false, awaiting: false, awaitedFirst: 0, awaitedLast: 0, pin: -1, pinApplied: false,
    waitTo: 0,
  }

  pure def replay(first: int, last: int): List[Change] =
    range(first, last + 1).foldl(List(), (q, x) => q.append({ pos: x, marker: 0 }))

  pure def increasing(q: List[Change]): bool =
    q.indices().forall(i => i == 0 or q[i - 1].pos < q[i].pos)

  val NODE_IDS = RELAYS.union(SUBSCRIBERS)

  def isDirect(n: str): bool = PRODUCERS.contains(INPUT.get(n))
  def producerOf(n: str): str = if (isDirect(n)) INPUT.get(n) else INPUT.get(INPUT.get(n))
  def hasRule(p: str): bool = REREADS.contains(p)
  def below(n: str): Set[str] = NODE_IDS.filter(m => INPUT.get(m) == n)
  def upstreamRunning(n: str): bool =
    if (isDirect(n)) producers.get(INPUT.get(n)).on else nodes.get(INPUT.get(n)).running

  // ---------------------------------------------------------------------
  // The port view
  // ---------------------------------------------------------------------

  // The positions that hold the producer's history: each running subscriber
  // that has not failed holds its saved entry, from the beginning (0) until
  // it saves a position. A stopped subscriber holds nothing ("A stopped
  // subscriber does not hold the producer's history").
  def heldPositions(p: str, ns: str -> Node): Set[int] =
    SUBSCRIBERS
      .filter(s => producerOf(s) == p and ns.get(s).running and not(ns.get(s).failed))
      .map(s => ns.get(s).saved)

  def pinsOf(p: str, ns: str -> Node): Set[int] =
    NODE_IDS.filter(n => producerOf(n) == p and ns.get(n).edge.pin >= 0).map(n => ns.get(n).edge.pin)

  // The oldest held position. It never moves backward, except to a pin;
  // several pins take the oldest position.
  def confirmation(p: str, prod: Producer, ns: str -> Node): int = {
    val held = heldPositions(p, ns)
    val base = if (held != Set()) imax(prod.confirmed, setMin(held)) else prod.confirmed
    val pins = pinsOf(p, ns)
    if (pins != Set()) imin(base, setMin(pins)) else base
  }

  // Persist, then publish: every change of the view is stored before anyone
  // reads it, so a restart resumes after the latest one.
  def withViews(ps: str -> Producer, ns: str -> Node): str -> Producer =
    PRODUCERS.mapBy(p => { ...ps.get(p), confirmed: confirmation(p, ps.get(p), ns) })

  // ---------------------------------------------------------------------
  // Edges
  // ---------------------------------------------------------------------

  // One change reaching an edge (EdgeDelivery::admit, decide and delivered).
  def route(e: Edge, pos: int, marker: int, filtered: bool): Edge =
    if (not(e.present))
      // Removed and not yet replaced: nothing is sent or recorded.
      e
    else if (not(e.on))
      // record_skip: a position the edge already delivered or skipped, sent
      // again by a re-read for another subscriber, is not missed again.
      // Without an ordering rule there is no position to record.
      if (not(filtered) or pos <= e.delivered or pos <= e.skipLast) e
      else { ...e, skipFirst: if (e.skipFirst == 0) pos else e.skipFirst, skipLast: pos }
    else if (not(filtered))
      { ...e, queue: e.queue.append({ pos: pos, marker: marker }), delivered: imax(e.delivered, pos) }
    else if (e.awaiting) {
      // Only the re-read ends the wait; the producer's new changes are
      // skipped until it arrives. Today any position at or before the last
      // one skipped counts as the re-read; with CATCH_UP_FROM_SAVED_POSITION
      // only one at or before the subscriber's first missing position does.
      val offered = if (e.awaitedLast > 0) e.awaitedLast else e.skipLast
      val rewound =
        if (e.waitTo > 0) pos <= e.waitTo
        else offered == 0 or pos <= offered
      if (not(rewound))
        { ...e, awaitedFirst: if (e.awaitedFirst == 0) pos else e.awaitedFirst, awaitedLast: pos }
      else
        // The wait ends and the repeat filter restarts: the subscriber's own
        // progress drops what it already has.
        decide({ ...e, awaiting: false, delivered: 0, pin: -1, pinApplied: false, waitTo: 0 }, pos, marker)
    }
    else
      decide(e, pos, marker)

  // The repeat filter, and the start marker of the first change after the
  // edge was switched back on with changes skipped: the last skipped
  // position, unless the producer re-read from the first skipped change; and
  // the last change skipped while waiting before this one, unless the re-read
  // starts at or before the first of them.
  pure def decide(e: Edge, pos: int, marker: int): Edge =
    if (e.delivered > 0 and pos <= e.delivered)
      e
    else {
      val throughSkip = if (e.resumed and pos > e.skipFirst) e.skipLast else 0
      val throughAwaited =
        if (e.resumed and e.awaitedFirst > 0 and pos > e.awaitedFirst) imin(pos - 1, e.awaitedLast) else 0
      { ...e,
        queue: e.queue.append({ pos: pos, marker: imax(marker, imax(throughSkip, throughAwaited)) }),
        delivered: imax(e.delivered, pos),
        resumed: false,
        skipFirst: if (e.resumed) 0 else e.skipFirst,
        skipLast: if (e.resumed) 0 else e.skipLast,
        awaitedFirst: 0,
        awaitedLast: 0 }
    }

  pure def markFailed(node: Node): Node =
    { ...node, failed: true, running: false,
      edge: { ...node.edge, on: false, queue: List(), awaiting: false, pin: -1, pinApplied: false, waitTo: 0 } }

  // A relay's or subscriber's Start (EdgeDelivery::switch, then
  // request_reread and Pin::settle). Its edge is switched on before its
  // bootstrap captures, then it is caught up.
  def started(n: str): str -> Node = {
    val node = nodes.get(n)
    val p = producerOf(n)
    val prod = producers.get(p)
    val isSub = SUBSCRIBERS.contains(n)
    val skipped = hasRule(p) and node.edge.skipFirst > 0
    // With CATCH_UP_FROM_SAVED_POSITION a subscriber's saved position, not
    // its edge's skip record, decides the catch-up: it waits whenever it is
    // behind what the producer emitted, and its own re-read covers every
    // change after its pin, so it needs no start marker.
    val bySaved = CATCH_UP_FROM_SAVED_POSITION and isSub
    val behind = bySaved and node.saved < prod.cursor
    val waits = if (bySaved) behind else skipped
    val e = { ...node.edge, present: true, on: true, resumed: skipped and not(behind) }
    val up = { ...node, running: true, replacing: false }
    val clean = { ...e, skipFirst: 0, skipLast: 0, resumed: false }
    // Pin::settle: the oldest of the owners' saved entries and, for the
    // waiting edge, its last delivery, or, when it delivered nothing in this
    // activation, the position the producer's activation started after.
    val owners = if (isSub) Set(node.saved) else below(n).map(m => nodes.get(m).saved)
    val edgeCandidate = if (e.delivered > 0) e.delivered else prod.startedAfter
    val candidates = owners.union(Set(edgeCandidate)).filter(x => x > 0)
    val target =
      if (candidates != Set()) setMin(candidates)
      else if (REREAD_FROM_START) 0
      else -1
    if (isSub and isDirect(n) and node.saved == 0)
      // No committed progress: a snapshot covers the history so far.
      nodes.set(n, { ...up, saved: prod.history, edge: clean })
    else if (isSub and isDirect(n) and not(hasRule(p)))
      // Catch-up from history (open_catch_up), or ResetRequired when the
      // position is gone.
      if (node.saved + 1 < prod.retainedFrom) nodes.set(n, markFailed(up))
      else nodes.set(n, { ...up, edge: { ...clean, queue: replay(node.saved + 1, prod.history) } })
    else if (isSub and node.saved + 1 < prod.retainedFrom)
      // The re-read check answers PositionUnavailable: ResetRequired.
      nodes.set(n, markFailed(up))
    else if (REFUSE_REREAD_CATCH_UP and isSub and node.saved < prod.cursor)
      // CW-121 option (b): a catch-up by re-read is refused.
      nodes.set(n, markFailed(up))
    else if (not(waits))
      nodes.set(n, { ...up, edge: e })
    else if (target < 0)
      // There is no position the producer can re-read after: the pin is
      // abandoned, and the next change carries the start marker.
      if (FAIL_ON_ABANDONED_REREAD and skipped)
        NODE_IDS.mapBy(m =>
          if (m == n) (if (isSub) markFailed(up) else { ...up, edge: e })
          else if (not(isSub) and INPUT.get(m) == n and SUBSCRIBERS.contains(m)) markFailed(nodes.get(m))
          else nodes.get(m))
      else
        nodes.set(n, { ...up, edge: e })
    else
      nodes.set(n, { ...up, edge: { ...e, awaiting: true, pin: target, pinApplied: false,
                                    waitTo: if (behind) node.saved + 1 else 0 } })
  }

  // ---------------------------------------------------------------------
  // Actions
  // ---------------------------------------------------------------------

  action init = all {
    producers' = PRODUCERS.mapBy(p => {
      history: if (WARM_START) 1 else 0, retainedFrom: 1, confirmed: if (WARM_START) 1 else 0, on: true,
      reading: if (WARM_START) 2 else 1, cursor: if (WARM_START) 1 else 0, startedAfter: 0,
    }),
    nodes' = NODE_IDS.mapBy(n => {
      saved: if (WARM_START and SUBSCRIBERS.contains(n)) 1 else 0,
      silentGap: false, failed: false, wanted: true, running: true, replacing: false,
      edge: { ...FRESH_EDGE, on: true, delivered: if (WARM_START) 1 else 0 },
    }),
    alive' = true,
    stops' = 0,
    crashes' = 0,
    replacements' = 0,
  }

  // The producer's stream gains a change, whether or not the producer runs.
  action write(p: str): bool = {
    val prod = producers.get(p)
    all {
      prod.history < MAX_POSITION,
      producers' = producers.set(p, { ...prod, history: prod.history + 1 }),
      nodes' = nodes, alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // The producer emits its next position on each of its edges.
  action emit(p: str): bool = {
    val prod = producers.get(p)
    val pos = prod.reading
    val ns = NODE_IDS.mapBy(n =>
      if (INPUT.get(n) == p) { ...nodes.get(n), edge: route(nodes.get(n).edge, pos, 0, hasRule(p)) }
      else nodes.get(n))
    all {
      alive,
      prod.on,
      pos <= prod.history,
      producers' = withViews(producers.set(p, { ...prod, reading: pos + 1, cursor: imax(prod.cursor, pos) }), ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // The producer re-reads its stream after the oldest pin it has not
  // applied yet, as far back as it retains.
  action reread(p: str): bool = {
    val prod = producers.get(p)
    val pinned = NODE_IDS.filter(n =>
      producerOf(n) == p and nodes.get(n).edge.pin >= 0 and not(nodes.get(n).edge.pinApplied))
    val from = setMin(pinned.map(n => nodes.get(n).edge.pin)) + 1
    val ns = NODE_IDS.mapBy(n =>
      if (pinned.contains(n)) { ...nodes.get(n), edge: { ...nodes.get(n).edge, pinApplied: true } }
      else nodes.get(n))
    all {
      alive,
      prod.on,
      pinned != Set(),
      producers' = withViews(
        producers.set(p, { ...prod, reading: imax(imin(prod.reading, from), prod.retainedFrom) }), ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // The producer releases its oldest retained position, one it has emitted:
  // at or before the confirmation while someone holds its history, any
  // emitted one otherwise.
  action release(p: str): bool = {
    val prod = producers.get(p)
    val held = heldPositions(p, nodes) != Set() or pinsOf(p, nodes) != Set()
    val bound = if (held) imin(prod.confirmed, prod.cursor) else prod.cursor
    all {
      RELEASE_HISTORY,
      alive,
      prod.on,
      prod.retainedFrom <= bound,
      producers' = producers.set(p, { ...prod, retainedFrom: prod.retainedFrom + 1 }),
      nodes' = nodes, alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // A subscriber handles the first change in its pipe and commits its
  // position with its state. Its input progress drops repeats. A start marker
  // after its saved position fails it (SourceResetRequired); a subscriber
  // without saved progress ignores the marker.
  action handle(n: str): bool = {
    val node = nodes.get(n)
    val change = node.edge.queue.head()
    val rest = { ...node.edge, queue: node.edge.queue.tail() }
    val missed = change.marker > 0 and node.saved > 0 and node.saved < change.marker
    val after =
      if (missed) markFailed(node)
      else if (change.pos <= node.saved) { ...node, edge: rest }
      else { ...node, saved: change.pos, silentGap: node.silentGap or change.pos > node.saved + 1, edge: rest }
    val ns = nodes.set(n, after)
    all {
      producers' = withViews(producers, ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // A stateless relay passes the first change in its pipe, with its start
  // marker, on to each of its output edges.
  action forward(n: str): bool = {
    val node = nodes.get(n)
    val change = node.edge.queue.head()
    val ns = NODE_IDS.mapBy(m =>
      if (m == n) { ...node, edge: { ...node.edge, queue: node.edge.queue.tail() } }
      else if (INPUT.get(m) == n)
        { ...nodes.get(m), edge: route(nodes.get(m).edge, change.pos, change.marker, hasRule(producerOf(n))) }
      else nodes.get(m))
    all {
      producers' = withViews(producers, ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  action deliver(n: str): bool = {
    val node = nodes.get(n)
    all {
      alive,
      node.running,
      node.edge.on,
      node.edge.queue.length() > 0,
      if (SUBSCRIBERS.contains(n)) handle(n) else forward(n),
    }
  }

  // The user stops a running relay or subscriber at a drained boundary. Its
  // edge is switched off, and its pin is released (release_reread).
  action userStop(n: str): bool = {
    val node = nodes.get(n)
    val ns = nodes.set(n, { ...node, wanted: false, running: false,
      edge: { ...node.edge, on: false, awaiting: false, pin: -1, pinApplied: false, waitTo: 0 } })
    all {
      alive,
      STOPPABLE.contains(n),
      stops < MAX_STOPS,
      node.running,
      not(node.replacing),
      node.edge.queue.length() == 0,
      producers' = withViews(producers, ns),
      nodes' = ns,
      alive' = alive, stops' = stops + 1, crashes' = crashes, replacements' = replacements,
    }
  }

  // The user starts a relay or subscriber that they stopped.
  action userStart(n: str): bool = {
    val node = nodes.get(n)
    val ns = started(n)
    val after = ns.set(n, { ...ns.get(n), wanted: true })
    all {
      alive,
      STOPPABLE.contains(n),
      not(node.wanted),
      not(node.running),
      not(node.failed),
      upstreamRunning(n),
      producers' = withViews(producers, after),
      nodes' = after,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // The graph starts a wanted relay or subscriber after a process restart.
  action systemStart(n: str): bool = {
    val node = nodes.get(n)
    val ns = started(n)
    all {
      alive,
      node.wanted,
      not(node.running),
      not(node.failed),
      not(node.replacing),
      upstreamRunning(n),
      producers' = withViews(producers, ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // The graph starts a producer after a process restart. It starts after its
  // port view's stored confirmation (record_start).
  action producerStart(p: str): bool = {
    val prod = producers.get(p)
    all {
      alive,
      not(prod.on),
      producers' = producers.set(p, { ...prod,
        on: true,
        reading: imax(prod.confirmed + 1, prod.retainedFrom),
        cursor: prod.confirmed,
        startedAfter: prod.confirmed }),
      nodes' = nodes, alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // A running subscriber is replaced by a new instance with the same
  // identity and saved progress. The old edge is removed first, so that no
  // edge records anything, or the new edge is installed first, switched off.
  action replaceBegin(n: str): bool = {
    val node = nodes.get(n)
    val ns = nodes.set(n, { ...node, running: false, replacing: true,
      edge: { ...node.edge, present: INSTALL_BEFORE_REMOVE, on: false, awaiting: false, pin: -1,
              pinApplied: false, waitTo: 0 } })
    all {
      alive,
      REPLACEABLE.contains(n),
      replacements < MAX_REPLACEMENTS,
      node.running,
      node.wanted,
      not(node.replacing),
      node.edge.queue.length() == 0,
      producers' = withViews(producers, ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements + 1,
    }
  }

  // The new instance starts with the old edge's skip record (inherit_skipped).
  action replaceEnd(n: str): bool = {
    val ns = started(n)
    all {
      alive,
      nodes.get(n).replacing,
      upstreamRunning(n),
      producers' = withViews(producers, ns),
      nodes' = ns,
      alive' = alive, stops' = stops, crashes' = crashes, replacements' = replacements,
    }
  }

  // The process restarts: everything held in memory is lost.
  action crash = all {
    crashes < MAX_CRASHES,
    alive,
    producers' = PRODUCERS.mapBy(p => { ...producers.get(p), on: false, reading: 0, cursor: 0, startedAfter: 0 }),
    nodes' = NODE_IDS.mapBy(n => { ...nodes.get(n), running: false, replacing: false,
      edge: if (PERSIST_SKIP_RECORDS)
              { ...FRESH_EDGE, skipFirst: nodes.get(n).edge.skipFirst, skipLast: nodes.get(n).edge.skipLast }
            else FRESH_EDGE }),
    alive' = false,
    stops' = stops,
    crashes' = crashes + 1,
    replacements' = replacements,
  }

  action processStart = all {
    not(alive),
    alive' = true,
    producers' = producers, nodes' = nodes, stops' = stops, crashes' = crashes, replacements' = replacements,
  }

  action step = {
    nondet p = PRODUCERS.oneOf()
    nondet n = NODE_IDS.oneOf()
    any {
      write(p),
      emit(p),
      reread(p),
      release(p),
      producerStart(p),
      deliver(n),
      userStop(n),
      userStart(n),
      systemStart(n),
      replaceBegin(n),
      replaceEnd(n),
      crash,
      processStart,
    }
  }

  // ---------------------------------------------------------------------
  // Properties
  // ---------------------------------------------------------------------

  // No silent data loss: a subscriber that commits its progress applies
  // every change once and in order, or fails explicitly (Known silent data
  // loss, CW-121 to CW-123).
  val noSilentLoss = SUBSCRIBERS.forall(s => not(nodes.get(s).silentGap))

  // A subscriber fails explicitly only when the history it needs is gone
  // ("History gone" in Catch-up requests): never while the producer still
  // retains every change after its saved position.
  val noNeedlessFailure = SUBSCRIBERS.forall(s =>
    nodes.get(s).failed implies producers.get(producerOf(s)).retainedFrom > nodes.get(s).saved + 1)

  // With an ordering rule, the edge into a subscriber delivers each position
  // once and in order ("Volatile edges switch with their subscriber").
  val edgeOrder = SUBSCRIBERS.forall(s =>
    hasRule(producerOf(s)) implies increasing(nodes.get(s).edge.queue))

  // Nothing more happens without a new write, stop, replacement or restart:
  // every producer emitted its history, every wanted component runs or has
  // failed, every pipe is empty and no re-read waits to begin.
  val quiet = and {
    alive,
    PRODUCERS.forall(p => producers.get(p).on and producers.get(p).reading > producers.get(p).history),
    NODE_IDS.forall(n => and {
      nodes.get(n).edge.queue.length() == 0,
      not(nodes.get(n).replacing),
      nodes.get(n).wanted implies (nodes.get(n).running or nodes.get(n).failed),
      not(nodes.get(n).edge.pin >= 0 and not(nodes.get(n).edge.pinApplied)),
    }),
  }

  // Progress: when nothing more happens, every running subscriber whose path
  // runs has caught up with its producer, and no edge still waits or pins
  // the view. A wait that never ends would stall the subscriber and hold the
  // producer's history.
  val caughtUpWhenQuiet = quiet implies and {
    SUBSCRIBERS.forall(s => {
      val node = nodes.get(s)
      val pathRuns = isDirect(s) or nodes.get(INPUT.get(s)).running
      val active = node.running and not(node.failed) and pathRuns
      active implies node.saved == producers.get(producerOf(s)).history
    }),
    NODE_IDS.forall(n => nodes.get(n).running implies and {
      not(nodes.get(n).edge.awaiting),
      nodes.get(n).edge.pin < 0,
    }),
  }

  // Witnesses: each is expected to be violated.
  val everyoneCaughtUp = SUBSCRIBERS.forall(s =>
    not(nodes.get(s).failed) and nodes.get(s).saved == MAX_POSITION)
  // Every disruption the instance allows happened, and every subscriber then
  // caught up with every change without failing.
  val witnessNoRecoveryAfterDisruption = not(and {
    stops == MAX_STOPS,
    crashes == MAX_CRASHES,
    replacements == MAX_REPLACEMENTS,
    everyoneCaughtUp,
  })
  // A subscriber failed explicitly.
  val witnessNoExplicitFailure = SUBSCRIBERS.forall(s => not(nodes.get(s).failed))
}

// ---------------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------------

// CW-121: one re-reading producer and two subscribers; q2 is stopped and the
// process restarts. The three options of CW-121 follow it.
// check: restart_current invariant noSilentLoss violated -- CW-121
// check: restart_current invariant edgeOrder holds
// check: restart_current invariant witnessNoRecoveryAfterDisruption violated -- witness
module restart_current {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// CW-121 option (a): the saved position decides the catch-up.
// check: restart_saved_position invariant noSilentLoss holds
// check: restart_saved_position invariant noNeedlessFailure holds
// check: restart_saved_position invariant edgeOrder holds
// check: restart_saved_position invariant caughtUpWhenQuiet holds
// check: restart_saved_position invariant witnessNoRecoveryAfterDisruption violated -- witness
module restart_saved_position {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = true, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// CW-121 option (b): a catch-up by re-read is refused. Never silent, but a
// subscriber whose history is retained fails or resets.
// check: restart_refuse_reread invariant noSilentLoss holds
// check: restart_refuse_reread invariant noNeedlessFailure violated -- option (b) fails a returning subscriber although its history is retained
// check: restart_refuse_reread invariant witnessNoExplicitFailure violated -- witness
module restart_refuse_reread {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = true, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// CW-121 option (c): the skip records survive the restart. Warm start, so
// that no subscriber needs a snapshot; both subscribers may return.
// check: restart_persisted_skips invariant noSilentLoss holds
// check: restart_persisted_skips invariant noNeedlessFailure violated -- CW-197: the one race_current shows; option (c) leaves it
// check: restart_persisted_skips invariant witnessNoRecoveryAfterDisruption violated -- witness
module restart_persisted_skips {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q1", "q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 2, MAX_CRASHES = 1, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = true, WARM_START = true
  ).*
}

// Subscribers stop and return in one process, so a returning subscriber may
// wait while emission is already under way past its first missing change.
// Warm start, so that no subscriber needs a snapshot.
// check: race_current invariant noSilentLoss holds
// check: race_current invariant noNeedlessFailure violated -- CW-197: a returning subscriber's wait ends on any position at or before its last skipped one, even from emission already past its first missing change (a re-read for another subscriber or for its own earlier return, or the producer's resumption); the start marker then fails it, although its history is retained and its own re-read is still to come
// check: race_current invariant caughtUpWhenQuiet holds
// check: race_saved_position invariant noSilentLoss holds
// check: race_saved_position invariant noNeedlessFailure holds
// check: race_saved_position invariant caughtUpWhenQuiet holds
// check: race_saved_position invariant witnessNoRecoveryAfterDisruption violated -- witness
module race_current {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q1", "q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 2, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = true
  ).*
}

module race_saved_position {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q1", "q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 2, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = true, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = true
  ).*
}

// A subscriber returns holding, from a snapshot, changes its producer has not
// emitted yet; one process, cold start.
// check: snapshot_ahead_current invariant noSilentLoss holds
// check: snapshot_ahead_current invariant noNeedlessFailure violated -- CW-197: an edge records as skipped changes its subscriber already holds from its snapshot; the re-read starts inside the skipped range, and the start marker (the last skipped position) fails the subscriber although it is receiving that change and its history is retained
// check: snapshot_ahead_current invariant caughtUpWhenQuiet violated -- CW-197: when the skipped changes are all ones the subscriber holds and the producer's activation started from no confirmed position, the pin settles at the saved position, the re-read starts after every skipped change, and the wait never ends while the pin holds the producer's history
// check: snapshot_ahead_saved_position invariant noSilentLoss holds
// check: snapshot_ahead_saved_position invariant noNeedlessFailure holds
// check: snapshot_ahead_saved_position invariant caughtUpWhenQuiet holds
// check: snapshot_ahead_saved_position invariant witnessNoRecoveryAfterDisruption violated -- witness
module snapshot_ahead_current {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q1", "q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 2, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

module snapshot_ahead_saved_position {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q1", "q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 2, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = true, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// Released history: a stopped subscriber does not hold the history, so one
// that returns behind it must fail explicitly rather than lose changes.
// check: released_history_current invariant noSilentLoss violated -- CW-121
// check: released_history_saved_position invariant noSilentLoss holds
// check: released_history_saved_position invariant noNeedlessFailure holds
// check: released_history_saved_position invariant caughtUpWhenQuiet holds
// check: released_history_saved_position invariant witnessNoExplicitFailure violated -- witness
// check: released_history_saved_position invariant witnessNoRecoveryAfterDisruption violated -- witness
module released_history_current {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = true,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

module released_history_saved_position {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set("q2"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = true,
    CATCH_UP_FROM_SAVED_POSITION = true, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// CW-122: a stateless relay t on a re-reading producer, with a subscriber qt
// behind it; t is stopped before any change reached it.
// check: relay_current invariant noSilentLoss violated -- CW-122
// check: relay_reread_from_start invariant noSilentLoss holds
// check: relay_reread_from_start invariant noNeedlessFailure holds
// check: relay_reread_from_start invariant caughtUpWhenQuiet holds
// check: relay_reread_from_start invariant witnessNoRecoveryAfterDisruption violated -- witness
// check: relay_fail_on_abandon invariant noSilentLoss holds
// check: relay_fail_on_abandon invariant noNeedlessFailure violated -- the minimum fix of CW-122 fails the subscriber although its history is retained
// check: relay_fail_on_abandon invariant witnessNoExplicitFailure violated -- witness
module relay_current {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set("t"), SUBSCRIBERS = Set("qt"),
    INPUT = Map("t" -> "a", "qt" -> "t"), STOPPABLE = Set("t"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

module relay_reread_from_start {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set("t"), SUBSCRIBERS = Set("qt"),
    INPUT = Map("t" -> "a", "qt" -> "t"), STOPPABLE = Set("t"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = true,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

module relay_fail_on_abandon {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set("t"), SUBSCRIBERS = Set("qt"),
    INPUT = Map("t" -> "a", "qt" -> "t"), STOPPABLE = Set("t"), REPLACEABLE = Set(),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 0, MAX_REPLACEMENTS = 0, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = true, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// CW-123: q2 is replaced while changes are made.
// check: replacement_current invariant noSilentLoss violated -- CW-123
// check: replacement_install_first invariant noSilentLoss holds
// check: replacement_install_first invariant caughtUpWhenQuiet holds
// check: replacement_install_first invariant witnessNoRecoveryAfterDisruption violated -- witness
// check: replacement_saved_position invariant noSilentLoss holds
// check: replacement_saved_position invariant caughtUpWhenQuiet holds
// check: replacement_saved_position invariant witnessNoRecoveryAfterDisruption violated -- witness
module replacement_current {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set(), REPLACEABLE = Set("q2"),
    MAX_POSITION = 3, MAX_STOPS = 0, MAX_CRASHES = 0, MAX_REPLACEMENTS = 1, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

module replacement_install_first {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set(), REPLACEABLE = Set("q2"),
    MAX_POSITION = 3, MAX_STOPS = 0, MAX_CRASHES = 0, MAX_REPLACEMENTS = 1, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = true,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

module replacement_saved_position {
  import catch_up(
    PRODUCERS = Set("a"), REREADS = Set("a"), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "a", "q2" -> "a"), STOPPABLE = Set(), REPLACEABLE = Set("q2"),
    MAX_POSITION = 3, MAX_STOPS = 0, MAX_CRASHES = 0, MAX_REPLACEMENTS = 1, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = true, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// A producer whose paired provider catches up from history is not affected:
// catch-up starts from the saved position, whatever the edge recorded.
// check: history_catch_up invariant noSilentLoss holds
// check: history_catch_up invariant noNeedlessFailure holds
// check: history_catch_up invariant caughtUpWhenQuiet holds
// check: history_catch_up invariant witnessNoRecoveryAfterDisruption violated -- witness
module history_catch_up {
  import catch_up(
    PRODUCERS = Set("b"), REREADS = Set(), RELAYS = Set(), SUBSCRIBERS = Set("q1", "q2"),
    INPUT = Map("q1" -> "b", "q2" -> "b"), STOPPABLE = Set("q2"), REPLACEABLE = Set("q2"),
    MAX_POSITION = 3, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 1, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = false, REREAD_FROM_START = false,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = false,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}

// The fixes together, on both kinds of producer, with a stop, a replacement
// and a restart.
// check: combined_fixed invariant noSilentLoss holds
// check: combined_fixed invariant noNeedlessFailure holds
// check: combined_fixed invariant caughtUpWhenQuiet holds
// check: combined_fixed invariant witnessNoRecoveryAfterDisruption violated -- witness
module combined_fixed {
  import catch_up(
    PRODUCERS = Set("a", "b"), REREADS = Set("a"), RELAYS = Set(),
    SUBSCRIBERS = Set("q1", "q2", "qb"),
    INPUT = Map("q1" -> "a", "q2" -> "a", "qb" -> "b"),
    STOPPABLE = Set("q2", "qb"), REPLACEABLE = Set("q1"),
    MAX_POSITION = 2, MAX_STOPS = 1, MAX_CRASHES = 1, MAX_REPLACEMENTS = 1, RELEASE_HISTORY = false,
    CATCH_UP_FROM_SAVED_POSITION = true, REREAD_FROM_START = true,
    FAIL_ON_ABANDONED_REREAD = false, INSTALL_BEFORE_REMOVE = true,
    REFUSE_REREAD_CATCH_UP = false, PERSIST_SKIP_RECORDS = false, WARM_START = false
  ).*
}
