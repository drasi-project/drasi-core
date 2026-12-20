// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// A starting state: how a subscriber takes the current contents of its
// producer and then the changes after them, with no change missing and no
// change twice, while the producer goes on publishing.
//
// This model states a design. It was written from what DrasiLib does today
// (the bootstrap sessions of lib/src/graph/bootstrap and the handover that
// `catch_up.qnt` leaves out), from `data_flow.qnt`, where a subscriber takes
// a starting state in one step, and from the systems that solved this
// before (the snapshot of Debezium and the watermarks of DBLog: note a
// position, read the contents, and go on from the noted position).
//
// The example: `orders` has run for a year and has a million orders.
// `big-orders` is added today. It takes the orders that `orders` has now,
// and then every change after them, while new orders keep coming.
//
// The rules:
// - S1. A starting state is the contents of the producer at one position,
//   its cut. The producer states the cut with the state. An exact state
//   has the effect of every change at or before the cut and of no later
//   one.
// - S2. The producer does not wait. It goes on publishing while the state
//   is read: a producer never waits for a subscriber that is not started
//   (`data_flow`, F3 and F6). The connection is on before the cut is
//   fixed, so it keeps every change after the cut for the subscriber.
// - S3. The subscriber takes the state in parts and saves each part. When
//   it has every part it saves, in one write, that the state is complete
//   and that its position is the cut. Until then it has no position and it
//   takes no change.
// - S4. After that the subscriber follows the changes. It drops a change
//   at or before its position (`process_restart.qnt`, R4): the connection may hold
//   some, because it was on before the cut was fixed.
// - S5. A state that is not complete is never used. When the process ends,
//   or the subscriber stops or fails, before the state is complete, the
//   parts that it saved are thrown away and it asks for a starting state
//   again. It gets a new cut.
// - S6. A subscriber whose state outlives the process takes a starting
//   state at its first start. It takes one again only when it cannot go on
//   from its saved position: its state is reset, its producer began a new
//   numbering (`data_flow`, F9), or it missed changes and its connection
//   makes it whole by a starting state (`data_flow`, F5). Its state is
//   then thrown away first. After a restart of the process it goes on from
//   its saved position.
// - S7. A subscriber whose state does not outlive the process takes a
//   starting state after every restart of the process (`process_restart.qnt`, R8).
// - S8. A state that is not exact. A producer that cannot read its
//   contents at one position gives a state that has every change at or
//   before the cut and can have later ones too. A subscriber that applies
//   a change that its state already has without effect (it keeps the last
//   version of each order) may take such a state. A subscriber that counts
//   each change needs an exact state: with another it has a change twice.
//
// Where DrasiLib differs today (the code calls a starting state a
// bootstrap). Each point was confirmed in the code on 2026-12-20:
// - S1: not every starting state states a cut. A bootstrap provider that
//   is apart from its source can complete with no position
//   (components/bootstrap-providers/postgres/src/snapshot.rs,
//   `watermarks: Vec::new()`).
// - S1 and S8: a cut can be fixed before the read, so the state can have
//   later changes. After lost history the subscriber's host takes the head
//   of the journal as the cut and then opens the read (`skip_unretained`
//   before `open_snapshot`,
//   components/host-sdk/src/plugins/bootstrap/subscriber.rs). Nothing says
//   whether a state is exact: `BootstrapCompletionKind`
//   (components/contracts/src/component/description.rs) has no value for
//   it, and no subscriber states that it needs an exact state.
// - S2: a source that passes on the starting state of its provider holds
//   its own output until the first of those states is complete
//   (`hold_live`, lib/src/graph/bootstrap/relay.rs). In S2 a producer never
//   waits.
// - S2: the changes that are kept for a subscriber while it reads have a
//   limit (`BootstrapWindowLimits`, lib/src/graph/component/lifecycle.rs:
//   1,024 envelopes or 16 MiB), and above it the start of the subscriber
//   fails (`WindowGap`, lib/src/graph/bootstrap/window.rs). This model has
//   no limit.
// - S5: a continuous model on a persistent store does not always throw a
//   state that is not complete away by itself. Its start can fail until a
//   reset is requested ("incomplete durable bootstrap requires explicit
//   recovery/reset", components/plugin-sdk/src/continuous_model/engine.rs).
// - S6: a reaction that takes a starting state takes one at every start,
//   whatever it keeps (`deliver_starting_state`,
//   components/host-sdk/src/plugins/proxy/starting_state.rs).
// Not confirmed: what a Continuous Query does with a change that its state
// already has; which pipes keep the changes for a subscriber while it
// reads; and whether the cut of a subscriber and its mark that the state is
// complete are one write for every kind of subscriber.
//
// DrasiLib symbols that the rules are named after: `BootstrapRequest` and
// `BootstrapMarker` (components/contracts/src/bootstrap/session.rs),
// `BootstrapWatermark`, the position that a starting state reached
// (components/contracts/src/bootstrap.rs), and `InputProgress::start_at`
// (lib/src/graph/engine/input_progress.rs).
//
// Abstracted away: content (a change is its position, and the contents of
// the producer are the effects of the changes that it published); a
// starting state from a provider that is apart from the source (the cut is
// then a position of the source that the provider states); several inputs
// of one subscriber; a producer that is not running when it is asked (the
// subscriber waits); the pipe: it keeps every change from
// the moment the connection is on and it has no limit; what the subscriber
// publishes itself (`changing_graph`, C1).
//
// Bounds: CHANGES changes, MAX_RESTARTS restarts of the process and
// MAX_RESETS resets of the subscriber, fixed by the instances at the end
// of the file.

module starting_state {
  const CHANGES: int
  const MAX_RESTARTS: int
  const MAX_RESETS: int
  // The state of the subscriber outlives the process.
  const SUBSCRIBER_PERSISTS: bool
  // The starting state is exact at its cut.
  const EXACT: bool
  // The subscriber applies a change that its state already has without
  // effect.
  const APPLIES_AGAIN_WITHOUT_EFFECT: bool

  pure val POSITIONS = 1.to(CHANGES)

  type State = {
    // The producer: the changes that it has published. Its contents are
    // the effects of all of them.
    published: int,
    // The connection: it is on, and the changes that it keeps for the
    // subscriber.
    on: bool,
    pipe: Set[int],
    // The reading of a starting state, in memory: it is open, its cut is
    // fixed, the cut, and the changes whose effect is in the parts so far.
    open: bool,
    cutFixed: bool,
    cut: int,
    parts: Set[int],
    // The subscriber, on its store: how many times the effect of each
    // change is in its state, whether the state is complete, and its
    // position.
    applied: int -> int,
    complete: bool,
    position: int,
    restarts: int,
    resets: int,
    // Monitors.
    readings: int,
    publishedWhileOpen: bool,
    coveredDropped: bool,
    thrownAway: bool,
    laterChangeInState: bool,
  }

  var s: State

  pure def lowest(positions: Set[int]): int = positions.fold(CHANGES + 1, (m, a) => if (a < m) a else m)
  pure val NOTHING: int -> int = POSITIONS.mapBy(k => 0)

  action init = all {
    s' = {
      published: 0, on: false, pipe: Set(), open: false, cutFixed: false, cut: 0, parts: Set(),
      applied: NOTHING, complete: false, position: 0, restarts: 0, resets: 0,
      readings: 0, publishedWhileOpen: false, coveredDropped: false, thrownAway: false, laterChangeInState: false,
    },
  }

  // S2: the producer publishes, whatever the subscriber does.
  action publish = {
    val k = s.published + 1
    all {
      k <= CHANGES,
      s' = { ...s,
        published: k,
        pipe: if (s.on) s.pipe.union(Set(k)) else s.pipe,
        publishedWhileOpen: s.publishedWhileOpen or s.open,
      },
    }
  }

  // S2 and S5: the subscriber asks for a starting state. The connection is
  // on from now. What an earlier reading left is thrown away.
  action ask = all {
    not(s.complete),
    not(s.open),
    s' = { ...s,
      on: true,
      open: true,
      cutFixed: false,
      cut: 0,
      parts: Set(),
      applied: NOTHING,
      readings: s.readings + 1,
      thrownAway: s.thrownAway or s.applied != NOTHING,
    },
  }

  // S1: the producer fixes the cut.
  action fixCut = all {
    s.open,
    not(s.cutFixed),
    s' = { ...s, cutFixed: true, cut: s.published },
  }

  // S3: the subscriber takes one part and saves it. S8: a part of a state
  // that is not exact can have the effect of a change after the cut.
  action takePart = {
    nondet k = POSITIONS.oneOf()
    all {
      s.open,
      s.cutFixed,
      not(s.parts.contains(k)),
      if (EXACT) k <= s.cut else k <= s.published,
      s' = { ...s,
        parts: s.parts.union(Set(k)),
        applied: s.applied.set(k, 1),
        laterChangeInState: s.laterChangeInState or k > s.cut,
      },
    }
  }

  // S3: one write says that the state is complete and that the position is
  // the cut.
  action completeState = all {
    s.open,
    s.cutFixed,
    1.to(s.cut).subseteq(s.parts),
    s' = { ...s, open: false, complete: true, position: s.cut },
  }

  // S4: the subscriber takes the next change of its pipe. It drops a
  // change at or before its position.
  action take = {
    val k = lowest(s.pipe)
    all {
      s.complete,
      s.pipe != Set(),
      k <= s.position + 1,
      s' =
        if (k <= s.position) { ...s, pipe: s.pipe.exclude(Set(k)), coveredDropped: true }
        else { ...s,
          pipe: s.pipe.exclude(Set(k)),
          position: k,
          applied: s.applied.set(k, if (APPLIES_AGAIN_WITHOUT_EFFECT) 1 else s.applied.get(k) + 1),
        },
    }
  }

  // S5, S6 and S7: the process ends and starts again.
  action restart = all {
    s.restarts < MAX_RESTARTS,
    s' = { ...s,
      restarts: s.restarts + 1,
      open: false,
      cutFixed: false,
      cut: 0,
      parts: Set(),
      applied: if (SUBSCRIBER_PERSISTS) s.applied else NOTHING,
      complete: SUBSCRIBER_PERSISTS and s.complete,
      position: if (SUBSCRIBER_PERSISTS) s.position else 0,
      thrownAway: s.thrownAway or (not(SUBSCRIBER_PERSISTS) and s.applied != NOTHING),
    },
  }

  // S6: the subscriber cannot go on from its saved position, and its
  // state is thrown away.
  action reset = all {
    s.resets < MAX_RESETS,
    s.complete,
    s' = { ...s, resets: s.resets + 1, complete: false, position: 0 },
  }

  action step = any { publish, ask, fixCut, takePart, completeState, take, restart, reset }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // S3 and S5: a state that is not complete has no position.
  val noPositionBeforeTheStateIsComplete = not(s.complete) implies s.position == 0

  // S1 and S4: a complete state has every change up to its position.
  val nothingMissing = s.complete implies POSITIONS.forall(k => k <= s.position implies s.applied.get(k) >= 1)

  // S1: with an exact state, a complete state has no change after its
  // position.
  val nothingAfterThePosition = s.complete implies POSITIONS.forall(k => k > s.position implies s.applied.get(k) == 0)

  // S4 and S8: the state has no change twice.
  val nothingTwice = POSITIONS.forall(k => s.applied.get(k) <= 1)

  // S2: the connection keeps every change after the position of a complete
  // state.
  val connectionKeepsEveryLaterChange =
    s.complete implies POSITIONS.forall(k => (k > s.position and k <= s.published) implies s.pipe.contains(k))

  // A subscriber that has taken every change has the contents of its
  // producer.
  val caughtUp: bool = s.complete and s.position == s.published and s.pipe.forall(k => k <= s.position)
  val caughtUpMeansTheProducersContents = caughtUp implies POSITIONS.forall(k =>
    s.applied.get(k) == (if (k <= s.published) 1 else 0))

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  val witnessNoCaughtUpAtTheEnd =
    not(caughtUp and s.published == CHANGES and s.restarts == MAX_RESTARTS and s.resets == MAX_RESETS)
  val witnessNoChangePublishedWhileTheStateIsRead = not(s.publishedWhileOpen)
  val witnessNoCoveredChangeDropped = not(s.coveredDropped)
  val witnessNoChangeAfterTheState = not(s.complete and s.readings == 1 and s.position > 0 and s.pipe.contains(s.position + 1))
  val witnessNoPartThrownAway = not(s.thrownAway)
  val witnessNoStateAskedAgain = s.readings <= 1
  val witnessNoRestartWithACompleteState = not(s.restarts > 0 and s.complete and s.readings == 1)
  val witnessNoStateWithALaterChange = not(s.complete and s.laterChangeInState)
  val witnessNoChangeTwice = POSITIONS.forall(k => s.applied.get(k) <= 1)
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// `big-orders` keeps its state on a store that outlives the process, and it
// counts: it needs an exact state.
// check: starting_state_exact invariant noPositionBeforeTheStateIsComplete holds
// check: starting_state_exact invariant nothingMissing holds
// check: starting_state_exact invariant nothingTwice holds
// check: starting_state_exact invariant connectionKeepsEveryLaterChange holds
// check: starting_state_exact invariant caughtUpMeansTheProducersContents holds
// check: starting_state_exact invariant nothingAfterThePosition holds
// check: starting_state_exact invariant witnessNoCaughtUpAtTheEnd violated -- witness
// check: starting_state_exact invariant witnessNoChangePublishedWhileTheStateIsRead violated -- witness: new orders came while the state was read
// check: starting_state_exact invariant witnessNoCoveredChangeDropped violated -- witness: the connection held an order that the state already had, and the subscriber dropped it
// check: starting_state_exact invariant witnessNoChangeAfterTheState violated -- witness
// check: starting_state_exact invariant witnessNoPartThrownAway violated -- witness: the process ended before the state was complete, and the saved parts were thrown away
// check: starting_state_exact invariant witnessNoStateAskedAgain violated -- witness
// check: starting_state_exact invariant witnessNoRestartWithACompleteState violated -- witness: after a restart the subscriber went on from its saved position and asked for no state
module starting_state_exact {
  import starting_state(
    CHANGES = 3,
    MAX_RESTARTS = 2,
    MAX_RESETS = 1,
    SUBSCRIBER_PERSISTS = true,
    EXACT = true,
    APPLIES_AGAIN_WITHOUT_EFFECT = false
  ).*
}

// The state is not exact, and `big-orders` keeps the last version of each
// order.
// check: starting_state_later_changes invariant noPositionBeforeTheStateIsComplete holds
// check: starting_state_later_changes invariant nothingMissing holds
// check: starting_state_later_changes invariant nothingTwice holds
// check: starting_state_later_changes invariant connectionKeepsEveryLaterChange holds
// check: starting_state_later_changes invariant caughtUpMeansTheProducersContents holds
// check: starting_state_later_changes invariant witnessNoCaughtUpAtTheEnd violated -- witness
// check: starting_state_later_changes invariant witnessNoStateWithALaterChange violated -- witness: the state had an order from after its cut, and the subscriber applied that order again without effect
module starting_state_later_changes {
  import starting_state(
    CHANGES = 3,
    MAX_RESTARTS = 2,
    MAX_RESETS = 1,
    SUBSCRIBER_PERSISTS = true,
    EXACT = false,
    APPLIES_AGAIN_WITHOUT_EFFECT = true
  ).*
}

// The state is not exact, and `big-orders` counts.
// check: starting_state_counted_twice invariant noPositionBeforeTheStateIsComplete holds
// check: starting_state_counted_twice invariant nothingMissing holds
// check: starting_state_counted_twice invariant connectionKeepsEveryLaterChange holds
// check: starting_state_counted_twice invariant witnessNoStateWithALaterChange violated -- witness
// check: starting_state_counted_twice invariant witnessNoChangeTwice violated -- witness: a subscriber that counts took a state that was not exact, and it has an order twice
module starting_state_counted_twice {
  import starting_state(
    CHANGES = 3,
    MAX_RESTARTS = 1,
    MAX_RESETS = 0,
    SUBSCRIBER_PERSISTS = true,
    EXACT = false,
    APPLIES_AGAIN_WITHOUT_EFFECT = false
  ).*
}

// `big-orders` keeps its state in memory.
// check: starting_state_memory invariant noPositionBeforeTheStateIsComplete holds
// check: starting_state_memory invariant nothingMissing holds
// check: starting_state_memory invariant nothingTwice holds
// check: starting_state_memory invariant connectionKeepsEveryLaterChange holds
// check: starting_state_memory invariant caughtUpMeansTheProducersContents holds
// check: starting_state_memory invariant nothingAfterThePosition holds
// check: starting_state_memory invariant witnessNoCaughtUpAtTheEnd violated -- witness
// check: starting_state_memory invariant witnessNoStateAskedAgain violated -- witness: after a restart the subscriber took a starting state again
// check: starting_state_memory invariant witnessNoPartThrownAway violated -- witness
module starting_state_memory {
  import starting_state(
    CHANGES = 3,
    MAX_RESTARTS = 2,
    MAX_RESETS = 0,
    SUBSCRIBER_PERSISTS = false,
    EXACT = true,
    APPLIES_AGAIN_WITHOUT_EFFECT = false
  ).*
}
