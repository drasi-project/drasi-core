// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Data flow: what one producer's changes do on the connections to its
// subscribers while both ends start, pause, stop and are replaced.
//
// This model states a design. It was written from what DrasiLib does today
// (`pipe.qnt`, `journal.qnt` and `catch_up.qnt` describe that in detail) and
// from the lifecycle design of `component_state.qnt`, in which a subscriber
// is never a dependency of its producer. DrasiLib differs from it today (see
// "Where DrasiLib differs today").
//
// The rules:
// - F1. A producer's output is one ordered stream. Each change has a
//   position, 1, 2, 3 and so on. A new object of a producer whose output
//   identity is not durable begins a new numbering.
// - F2. A subscription belongs to the graph, not to the subscriber. It
//   exists while the connection exists, and it knows the next position that
//   the subscriber must account for.
// - F3. An edge is on while its subscriber is started (running, paused or
//   draining). An edge of a volatile pipe is off at other times, and the
//   producer then skips it: the producer does not wait for a subscriber
//   that is not started. A durable pipe is always on and keeps every change
//   after the subscriber's position.
// - F4. A lossless pipe that is on and full makes the producer wait. A
//   lossy pipe drops its oldest change instead. A lossless pipe may state a
//   limit after which it cuts a slow subscriber off (`changing_graph.qnt`,
//   C4).
// - F5. A subscriber never takes a change while an earlier one is missing.
//   It is first made whole in the way its connection allows: the producer
//   replays the missing changes ("replay"), or the subscriber takes the
//   producer's current contents ("startingState"), or it is told which
//   changes it missed ("changesOnly"). A pipe that keeps the changes (a
//   durable pipe) is the fourth way: it keeps them in memory or it persists
//   them. The two differ only at a restart of the process, which this model
//   does not have. The check refuses a connection that
//   states none of them, and a subscriber waits while its producer and its
//   pipe do not give the way that its connection states (`graph_topology.qnt`,
//   T6). The model keeps a connection that states none ("none") to show
//   why: the subscriber stops with a reset required.
// - F6. A first start is the same case: the changes published before it are
//   missing. So a producer never waits for its subscribers before it starts.
// - F7. A paused subscriber takes nothing and its edge stays on. A paused
//   producer publishes nothing.
// - F8. When the producer stops, each started subscriber drains: it takes
//   what its pipe still holds, then stops (Blocked in `component_state`). A
//   subscriber that publishes takes only what it can pass on
//   (`changing_graph.qnt`, C3); the subscribers of this model do not publish.
// - F9. When the object of a producer with a volatile output identity is
//   replaced, the pipes of its subscribers are emptied and each subscriber's
//   view is stale: it is made whole by a starting state, or told of the
//   reset, before it takes a change of the new numbering.
//
// Where DrasiLib differs today:
// - A producer can wait for its subscribers (`waitForSubscribers`,
//   `starts_after_subscribers`, `Wait::StartsAfterSubscribers`), and the
//   graph starts subscribers before producers except across a
//   `RequiresRunning` connection (lib/AGENTS.md). The design has F5 and F6
//   in place of both.
// - A volatile edge is switched off at the stop request, at the completion
//   of the stop and at a failure, and on when the subscriber's Start begins
//   (lib/src/graph/engine/edge_delivery.rs). F3 states one rule for it.
// - A subscriber that commits its progress and can use neither a replay nor
//   a re-read is refused when its edge is bound (`CatchUpUnavailable`). The
//   design refuses every connection that states no way to catch up. The
//   model lets one bind and shows what then happens ("none").
//
// DrasiLib symbols that the rules are named after: `PipeKind`,
// `PipeCapability::Backpressure`, `SubscriptionStart`, `QosChannel::subscribe`
// and `retire`, `EdgeDelivery`, `Capability::Replay`, `StartingState`,
// `OutputIdentity`, `StopMode::Drain`, the output incarnation
// (lib/src/graph/incarnations.rs).
//
// Abstracted away: content (a change is its position); a subscriber takes,
// handles and confirms a change in one step, so the redelivery of a change
// that was taken and not confirmed does not appear (`pipe.qnt`,
// `recovery_chain.qnt`); a process restart (`journal.qnt`, `catch_up.qnt`);
// the handover between a starting state and the changes after it; history
// limits (a replay always finds the change); several inputs of one
// subscriber; the states of `component_state` other than started, paused,
// draining and stopped.
//
// Bounds: SUBSCRIBERS subscribers of one producer, CHANGES changes in each
// numbering, pipes of CAPACITY changes and MAX_EVENTS starts, pauses, stops
// and replacements, fixed by the instances at the end of the file.
module data_flow {
  const SUBSCRIBERS: int
  // The subscribers whose pipe is lossless.
  const LOSSLESS: Set[int]
  // The subscribers whose pipe is durable.
  const DURABLE: Set[int]
  // How each subscriber is made whole: "replay", "startingState",
  // "changesOnly" or "none".
  const RETURN: int -> str
  // The producer's output identity is durable.
  const DURABLE_IDENTITY: bool
  const CAPACITY: int
  const CHANGES: int
  const MAX_EVENTS: int

  pure val SUBS = 0.to(SUBSCRIBERS - 1)

  pure val Stopped = "Stopped"
  pure val Running = "Running"
  pure val Quiesced = "Quiesced"
  pure val Draining = "Draining"
  pure val ResetRequired = "ResetRequired"

  type Producer = { state: str, published: int, numbering: int }
  type Subscription = {
    state: str,
    // It has started since the connection was bound, and stopped after that.
    started: bool,
    stoppedOnce: bool,
    // Its view is of an earlier numbering.
    stale: bool,
    // The next position it must account for.
    next: int,
    // The positions the pipe holds for it.
    pipe: Set[int],
    // The positions whose effect it has, and the ones it was told it missed.
    view: Set[int],
    reported: Set[int],
    // Its lossy pipe dropped a change. It was told of a reset, got a replay,
    // took a starting state, drained.
    dropped: bool,
    resets: int,
    replayed: bool,
    seeded: bool,
    drained: bool,
  }

  var p: Producer
  var subs: int -> Subscription
  var events: int

  def sub(i: int): Subscription = subs.get(i)
  pure def lowest(positions: Set[int]): int = positions.fold(CHANGES + 1, (m, a) => if (a < m) a else m)

  // F3.
  def on(i: int): bool = or {
    DURABLE.contains(i),
    sub(i).state == Running,
    sub(i).state == Quiesced,
    sub(i).state == Draining,
  }
  def full(i: int): bool = sub(i).pipe.size() >= CAPACITY
  // F4.
  def holds(i: int): bool = on(i) and LOSSLESS.contains(i) and full(i)
  val producerWaits: bool = SUBS.exists(i => holds(i))
  // The next position is missing: it was published and the pipe does not
  // hold it.
  def hole(i: int): bool = sub(i).next <= p.published and not(sub(i).pipe.contains(sub(i).next))
  def needsReturn(i: int): bool = sub(i).stale or hole(i)

  action init = all {
    p' = { state: Stopped, published: 0, numbering: 0 },
    subs' = SUBS.mapBy(i => {
      state: Stopped, started: false, stoppedOnce: false, stale: false, next: 1, pipe: Set(),
      view: Set(), reported: Set(), dropped: false, resets: 0, replayed: false, seeded: false, drained: false }),
    events' = 0,
  }

  // ------------------------------------------------------------------
  // Data steps
  // ------------------------------------------------------------------

  action publish = {
    val position = p.published + 1
    all {
      p.state == Running,
      position <= CHANGES,
      not(producerWaits),
      p' = { ...p, published: position },
      subs' = SUBS.mapBy(i =>
        if (not(on(i))) sub(i)
        else if (full(i)) { ...sub(i), pipe: sub(i).pipe.exclude(Set(lowest(sub(i).pipe))).union(Set(position)), dropped: true }
        else { ...sub(i), pipe: sub(i).pipe.union(Set(position)) }),
      events' = events,
    }
  }

  action take = {
    nondet i = SUBS.oneOf()
    all {
      sub(i).state == Running or sub(i).state == Draining,
      not(sub(i).stale),
      sub(i).pipe.contains(sub(i).next),
      subs' = subs.set(i, { ...sub(i), pipe: sub(i).pipe.exclude(Set(sub(i).next)),
        view: sub(i).view.union(Set(sub(i).next)), next: sub(i).next + 1 }),
      p' = p,
      events' = events,
    }
  }

  // F5: the producer replays the missing change.
  action replay = {
    nondet i = SUBS.oneOf()
    all {
      RETURN.get(i) == "replay",
      sub(i).state == Running,
      p.state == Running,
      not(sub(i).stale),
      hole(i),
      subs' = subs.set(i, { ...sub(i), view: sub(i).view.union(Set(sub(i).next)), next: sub(i).next + 1, replayed: true }),
      p' = p,
      events' = events,
    }
  }

  // F5: the subscriber takes the producer's current contents.
  action takeStartingState = {
    nondet i = SUBS.oneOf()
    all {
      RETURN.get(i) == "startingState",
      sub(i).state == Running,
      p.state == Running,
      needsReturn(i),
      subs' = subs.set(i, { ...sub(i), view: 1.to(p.published), reported: Set(), next: p.published + 1,
        pipe: Set(), stale: false, seeded: true }),
      p' = p,
      events' = events,
    }
  }

  // F5: the subscriber is told what it missed.
  action reportMissed = {
    nondet i = SUBS.oneOf()
    val upTo = if (sub(i).pipe == Set()) p.published + 1 else lowest(sub(i).pipe)
    all {
      RETURN.get(i) == "changesOnly",
      sub(i).state == Running,
      needsReturn(i),
      subs' = subs.set(i,
        if (sub(i).stale) { ...sub(i), view: Set(), reported: Set(), resets: sub(i).resets + 1, stale: false }
        else { ...sub(i), reported: sub(i).reported.union(sub(i).next.to(upTo - 1)), next: upTo }),
      p' = p,
      events' = events,
    }
  }

  // F5: no way to be made whole.
  action requireReset = {
    nondet i = SUBS.oneOf()
    all {
      RETURN.get(i) == "none" or (RETURN.get(i) == "replay" and sub(i).stale),
      sub(i).state == Running,
      needsReturn(i),
      subs' = subs.set(i, { ...sub(i), state: ResetRequired, pipe: Set() }),
      p' = p,
      events' = events,
    }
  }

  // F8: a draining subscriber has taken what it can.
  action finishDrain = {
    nondet i = SUBS.oneOf()
    all {
      sub(i).state == Draining,
      not(sub(i).pipe.contains(sub(i).next)),
      subs' = subs.set(i, { ...sub(i), state: Stopped, stoppedOnce: true, drained: true }),
      p' = p,
      events' = events,
    }
  }

  // ------------------------------------------------------------------
  // Lifecycle events
  // ------------------------------------------------------------------

  action event(nextProducer: Producer, nextSubs: int -> Subscription): bool = all {
    events < MAX_EVENTS,
    p' = nextProducer,
    subs' = nextSubs,
    events' = events + 1,
  }

  // A subscriber starts only while its producer is started
  // (`component_state`: every producer is a dependency).
  action startSubscriber = {
    nondet i = SUBS.oneOf()
    all {
      sub(i).state == Stopped,
      p.state != Stopped,
      event(p, subs.set(i, { ...sub(i), state: Running, started: true, drained: false })),
    }
  }

  action stopSubscriber = {
    nondet i = SUBS.oneOf()
    all {
      sub(i).state == Running or sub(i).state == Quiesced,
      event(p, subs.set(i, { ...sub(i), state: Stopped, stoppedOnce: true })),
    }
  }

  action pauseSubscriber = {
    nondet i = SUBS.oneOf()
    all { sub(i).state == Running, event(p, subs.set(i, { ...sub(i), state: Quiesced })) }
  }

  action resumeSubscriber = {
    nondet i = SUBS.oneOf()
    all { sub(i).state == Quiesced, event(p, subs.set(i, { ...sub(i), state: Running })) }
  }

  action startProducer = all {
    p.state == Stopped,
    event({ ...p, state: Running }, SUBS.mapBy(i => { ...sub(i), drained: false })),
  }
  action pauseProducer = all { p.state == Running, event({ ...p, state: Quiesced }, subs) }
  action resumeProducer = all { p.state == Quiesced, event({ ...p, state: Running }, subs) }

  // F8.
  action stopProducer = all {
    p.state != Stopped,
    event({ ...p, state: Stopped },
      SUBS.mapBy(i => if (sub(i).state == Running or sub(i).state == Quiesced) { ...sub(i), state: Draining } else sub(i))),
  }

  // F9: the producer's object is replaced while it is stopped and its
  // subscribers have drained.
  action replaceProducer = all {
    p.state == Stopped,
    SUBS.forall(i => sub(i).state != Draining),
    event(
      if (DURABLE_IDENTITY) p else { ...p, published: 0, numbering: p.numbering + 1 },
      if (DURABLE_IDENTITY) subs
      else SUBS.mapBy(i => { ...sub(i), pipe: Set(), next: 1,
        stale: sub(i).stale or sub(i).view != Set() or sub(i).reported != Set() })),
  }

  action step = any {
    publish, take, replay, takeStartingState, reportMissed, requireReset, finishDrain,
    startSubscriber, stopSubscriber, pauseSubscriber, resumeSubscriber,
    startProducer, pauseProducer, resumeProducer, stopProducer, replaceProducer,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // F5: every change before the subscriber's next position is in its view,
  // or the subscriber was told that it missed it. No change is lost unseen.
  val everyChangeAccountedFor = SUBS.forall(i => not(sub(i).stale) implies
    1.to(sub(i).next - 1).subseteq(sub(i).view.union(sub(i).reported)))

  val pipeHoldsOnlyWhatIsOwed = SUBS.forall(i => sub(i).pipe.subseteq(sub(i).next.to(p.published)))
  val pipeWithinCapacity = SUBS.forall(i => sub(i).pipe.size() <= CAPACITY)
  val viewWithinPublished = SUBS.forall(i => not(sub(i).stale) implies sub(i).view.subseteq(1.to(p.published)))
  // A subscriber never gets a change twice.
  val nothingTwice = SUBS.forall(i => not(sub(i).stale) implies sub(i).view.intersect(sub(i).pipe) == Set())

  // F4: a lossless pipe never drops a change.
  val losslessPipeNeverDrops = SUBS.forall(i => LOSSLESS.contains(i) implies not(sub(i).dropped))

  // F3: a durable pipe keeps every change after the subscriber's position.
  val durablePipeKeepsEverything = SUBS.forall(i => DURABLE.contains(i) implies and {
    sub(i).pipe == sub(i).next.to(p.published),
    sub(i).reported == Set(),
  })

  // The subscriber never misses a change: nothing is reported as missed, no
  // reset is reported and none is required.
  val nothingMissed = SUBS.forall(i => and {
    sub(i).reported == Set(),
    sub(i).resets == 0,
    sub(i).state != ResetRequired,
  })

  // F6: a first start never ends in a reset.
  val firstStartNeedsNoReset = not(SUBS.exists(i => sub(i).state == ResetRequired and not(sub(i).stoppedOnce)))

  // F3: the producer waits only for a subscriber that is started.
  val producerWaitsOnlyForStartedSubscriber = SUBS.forall(i => holds(i) implies or {
    sub(i).state == Running,
    sub(i).state == Quiesced,
    sub(i).state == Draining,
  })

  // F8: a drain leaves nothing in the pipe that the subscriber could take.
  val drainLeavesNothingToTake = SUBS.forall(i =>
    (sub(i).drained and sub(i).state == Stopped and p.state == Stopped) implies not(sub(i).pipe.contains(sub(i).next)))
  // After a drain on a durable pipe the subscriber has every change.
  val durableDrainHasEverything = SUBS.forall(i =>
    (DURABLE.contains(i) and sub(i).drained and sub(i).state == Stopped and p.state == Stopped)
      implies sub(i).view == 1.to(p.published))

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  val witnessNoCaughtUp = not(SUBS.exists(i => sub(i).state == Running and sub(i).view == 1.to(CHANGES)))
  val witnessNoSkippedWhileStopped = not(SUBS.exists(i => sub(i).state == Stopped and sub(i).started and hole(i)))
  val witnessNoMissedBeforeFirstStart = not(SUBS.exists(i => not(sub(i).started) and hole(i)))
  val witnessNoDropByLossyPipe = not(SUBS.exists(i => sub(i).dropped))
  val witnessNoReplay = not(SUBS.exists(i => sub(i).replayed))
  val witnessNoStartingState = not(SUBS.exists(i => sub(i).seeded))
  val witnessNoStartingStateAfterReplacement = not(SUBS.exists(i => sub(i).seeded and p.numbering > 0 and not(sub(i).stale)))
  val witnessNoFirstChangesMissed = not(SUBS.exists(i => not(sub(i).stoppedOnce) and sub(i).reported != Set()))
  val witnessNoResetReported = not(SUBS.exists(i => sub(i).resets > 0))
  val witnessNoResetRequired = not(SUBS.exists(i => sub(i).state == ResetRequired))
  val witnessNoDrain = not(SUBS.exists(i => sub(i).drained and sub(i).view != Set()))
  val witnessNoProducerHeldByPausedSubscriber = not(SUBS.exists(i => holds(i) and sub(i).state == Quiesced))
  val witnessNoProducerHeldByStoppedSubscriber = not(SUBS.exists(i => holds(i) and sub(i).state == Stopped and sub(i).started))
  val witnessNoProducerHeldBeforeFirstStart = not(SUBS.exists(i => holds(i) and not(sub(i).started)))
  // One paused subscriber on a lossless pipe keeps the producer's changes
  // from a subscriber that runs.
  val witnessNoOtherSubscriberHeldBack = not(SUBS.exists(i => SUBS.exists(j => and {
    i != j, holds(i), sub(i).state == Quiesced, sub(j).state == Running,
    p.state == Running, p.published < CHANGES, sub(j).next == p.published + 1,
  })))
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// A lossless volatile pipe from a producer that can replay.
// check: data_flow_replay invariant everyChangeAccountedFor holds
// check: data_flow_replay invariant pipeHoldsOnlyWhatIsOwed holds
// check: data_flow_replay invariant pipeWithinCapacity holds
// check: data_flow_replay invariant viewWithinPublished holds
// check: data_flow_replay invariant nothingTwice holds
// check: data_flow_replay invariant losslessPipeNeverDrops holds
// check: data_flow_replay invariant drainLeavesNothingToTake holds
// check: data_flow_replay invariant nothingMissed holds
// check: data_flow_replay invariant firstStartNeedsNoReset holds
// check: data_flow_replay invariant producerWaitsOnlyForStartedSubscriber holds
// check: data_flow_replay invariant witnessNoCaughtUp violated -- witness
// check: data_flow_replay invariant witnessNoMissedBeforeFirstStart violated -- witness
// check: data_flow_replay invariant witnessNoSkippedWhileStopped violated -- witness
// check: data_flow_replay invariant witnessNoReplay violated -- witness
// check: data_flow_replay invariant witnessNoDrain violated -- witness
// check: data_flow_replay invariant witnessNoProducerHeldByPausedSubscriber violated -- witness: a paused subscriber on a lossless pipe makes its producer wait
module data_flow_replay {
  import data_flow(
    SUBSCRIBERS = 1,
    LOSSLESS = Set(0),
    DURABLE = Set(),
    RETURN = Map(0 -> "replay"),
    DURABLE_IDENTITY = true,
    CAPACITY = 1,
    CHANGES = 3,
    MAX_EVENTS = 4
  ).*
}

// A lossy pipe from a producer with a volatile output identity that gives a
// starting state.
// check: data_flow_starting_state invariant everyChangeAccountedFor holds
// check: data_flow_starting_state invariant pipeHoldsOnlyWhatIsOwed holds
// check: data_flow_starting_state invariant pipeWithinCapacity holds
// check: data_flow_starting_state invariant viewWithinPublished holds
// check: data_flow_starting_state invariant nothingTwice holds
// check: data_flow_starting_state invariant drainLeavesNothingToTake holds
// check: data_flow_starting_state invariant nothingMissed holds
// check: data_flow_starting_state invariant firstStartNeedsNoReset holds
// check: data_flow_starting_state invariant producerWaitsOnlyForStartedSubscriber holds
// check: data_flow_starting_state invariant witnessNoDropByLossyPipe violated -- witness
// check: data_flow_starting_state invariant witnessNoStartingState violated -- witness
// check: data_flow_starting_state invariant witnessNoStartingStateAfterReplacement violated -- witness
module data_flow_starting_state {
  import data_flow(
    SUBSCRIBERS = 1,
    LOSSLESS = Set(),
    DURABLE = Set(),
    RETURN = Map(0 -> "startingState"),
    DURABLE_IDENTITY = false,
    CAPACITY = 1,
    CHANGES = 2,
    MAX_EVENTS = 6
  ).*
}

// A lossless volatile pipe to a subscriber that follows changes only.
// check: data_flow_changes_only invariant everyChangeAccountedFor holds
// check: data_flow_changes_only invariant pipeHoldsOnlyWhatIsOwed holds
// check: data_flow_changes_only invariant pipeWithinCapacity holds
// check: data_flow_changes_only invariant viewWithinPublished holds
// check: data_flow_changes_only invariant nothingTwice holds
// check: data_flow_changes_only invariant losslessPipeNeverDrops holds
// check: data_flow_changes_only invariant drainLeavesNothingToTake holds
// check: data_flow_changes_only invariant firstStartNeedsNoReset holds
// check: data_flow_changes_only invariant producerWaitsOnlyForStartedSubscriber holds
// check: data_flow_changes_only invariant nothingMissed violated -- witness: a subscriber that follows changes only misses what its producer published while it was not started, and is told so
// check: data_flow_changes_only invariant witnessNoFirstChangesMissed violated -- witness
// check: data_flow_changes_only invariant witnessNoResetReported violated -- witness
module data_flow_changes_only {
  import data_flow(
    SUBSCRIBERS = 1,
    LOSSLESS = Set(0),
    DURABLE = Set(),
    RETURN = Map(0 -> "changesOnly"),
    DURABLE_IDENTITY = false,
    CAPACITY = 1,
    CHANGES = 2,
    MAX_EVENTS = 6
  ).*
}

// A durable lossless pipe.
// check: data_flow_durable invariant everyChangeAccountedFor holds
// check: data_flow_durable invariant pipeHoldsOnlyWhatIsOwed holds
// check: data_flow_durable invariant pipeWithinCapacity holds
// check: data_flow_durable invariant viewWithinPublished holds
// check: data_flow_durable invariant nothingTwice holds
// check: data_flow_durable invariant losslessPipeNeverDrops holds
// check: data_flow_durable invariant drainLeavesNothingToTake holds
// check: data_flow_durable invariant durablePipeKeepsEverything holds
// check: data_flow_durable invariant durableDrainHasEverything holds
// check: data_flow_durable invariant nothingMissed holds
// check: data_flow_durable invariant firstStartNeedsNoReset holds
// check: data_flow_durable invariant producerWaitsOnlyForStartedSubscriber violated -- witness: a subscriber that is not started makes its producer wait once its durable pipe is full
// check: data_flow_durable invariant witnessNoProducerHeldByStoppedSubscriber violated -- witness
// check: data_flow_durable invariant witnessNoProducerHeldBeforeFirstStart violated -- witness: a durable lossless pipe is on before its subscriber's first start, and makes the producer wait when it is full
// check: data_flow_durable invariant witnessNoCaughtUp violated -- witness
// check: data_flow_durable invariant witnessNoDrain violated -- witness
module data_flow_durable {
  import data_flow(
    SUBSCRIBERS = 1,
    LOSSLESS = Set(0),
    DURABLE = Set(0),
    RETURN = Map(0 -> "replay"),
    DURABLE_IDENTITY = true,
    CAPACITY = 1,
    CHANGES = 3,
    MAX_EVENTS = 4
  ).*
}

// A lossless volatile pipe from a producer that can neither replay nor give
// a starting state, to a subscriber that needs every change. The design
// refuses this connection (`graph_topology.qnt`, T6). DrasiLib makes such a
// producer wait for its subscriber today (`waitForSubscribers`).
// check: data_flow_none invariant everyChangeAccountedFor holds
// check: data_flow_none invariant pipeHoldsOnlyWhatIsOwed holds
// check: data_flow_none invariant pipeWithinCapacity holds
// check: data_flow_none invariant viewWithinPublished holds
// check: data_flow_none invariant nothingTwice holds
// check: data_flow_none invariant losslessPipeNeverDrops holds
// check: data_flow_none invariant drainLeavesNothingToTake holds
// check: data_flow_none invariant producerWaitsOnlyForStartedSubscriber holds
// check: data_flow_none invariant firstStartNeedsNoReset violated -- witness: without a way to be made whole, a subscriber that starts after its producer published stops with a reset required
// check: data_flow_none invariant witnessNoResetRequired violated -- witness
module data_flow_none {
  import data_flow(
    SUBSCRIBERS = 1,
    LOSSLESS = Set(0),
    DURABLE = Set(),
    RETURN = Map(0 -> "none"),
    DURABLE_IDENTITY = true,
    CAPACITY = 1,
    CHANGES = 2,
    MAX_EVENTS = 3
  ).*
}

// Two subscribers of one producer: one on a lossless pipe with a replay, one
// on a lossy pipe with a starting state.
// check: data_flow_fan_out invariant everyChangeAccountedFor holds
// check: data_flow_fan_out invariant pipeHoldsOnlyWhatIsOwed holds
// check: data_flow_fan_out invariant pipeWithinCapacity holds
// check: data_flow_fan_out invariant viewWithinPublished holds
// check: data_flow_fan_out invariant nothingTwice holds
// check: data_flow_fan_out invariant losslessPipeNeverDrops holds
// check: data_flow_fan_out invariant drainLeavesNothingToTake holds
// check: data_flow_fan_out invariant nothingMissed holds
// check: data_flow_fan_out invariant firstStartNeedsNoReset holds
// check: data_flow_fan_out invariant producerWaitsOnlyForStartedSubscriber holds
// check: data_flow_fan_out invariant witnessNoOtherSubscriberHeldBack violated -- witness: one paused subscriber on a lossless pipe keeps the producer from publishing to a subscriber that runs
// check: data_flow_fan_out invariant witnessNoReplay violated -- witness
// check: data_flow_fan_out invariant witnessNoStartingState violated -- witness
module data_flow_fan_out {
  import data_flow(
    SUBSCRIBERS = 2,
    LOSSLESS = Set(0),
    DURABLE = Set(),
    RETURN = Map(0 -> "replay", 1 -> "startingState"),
    DURABLE_IDENTITY = true,
    CAPACITY = 1,
    CHANGES = 2,
    MAX_EVENTS = 4
  ).*
}
