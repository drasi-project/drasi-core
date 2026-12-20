// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// A restart of the process: what a source, a continuous model that keeps
// state and a reaction keep and lose when the process ends at any moment,
// and how each change still gets through.
//
// This model states a design. It was written from what DrasiLib does today
// (`recovery_chain.qnt`, `journal.qnt` and `catch_up.qnt` describe that in
// detail), from the data flow design of `data_flow.qnt`, which has no
// restart of the process, and from the systems that solved this before
// (one write for the position, the state and the output, as in Kafka's
// transactions and MillWheel; an output that is saved before it is sent,
// MillWheel's "strong productions"; a sink that gets a stable identity for
// each change, as in Spark and Flink).
//
// The example: the source `orders` reads the orders of a shop. The
// continuous model `big-orders` keeps the orders above an amount. The
// reaction `email` sends a mail for each change of `big-orders`.
//
// The rules:
// - R1. A restart of the process ends every object. It loses what a
//   component or a pipe keeps in memory: a change that a component has
//   taken and not saved, the changes in a pipe that keeps them in memory,
//   and what a reaction has taken and not delivered. It keeps what is on a
//   store that outlives the process: a component's saved state, its saved
//   position on each input, its saved output, the changes of a pipe that
//   persists them, and the graph's record of what is confirmed.
// - R2. One write. A component that keeps state saves the effect of a
//   change on its state, its position on that input and the output for
//   that change in one write. After a restart it has all three or none.
// - R3. Save, then publish. A component publishes an output only after the
//   write that holds it, and it keeps the saved output until the output is
//   confirmed (R5). After a restart it publishes each saved output that is
//   not confirmed again, with the same position. It does not compute it
//   again.
// - R4. A subscriber's saved position decides what it takes. It takes the
//   change after that position and no other (`data_flow`, F5). So a change
//   that it took and did not save comes again after a restart, and a
//   change that it saved never counts twice.
// - R5. Confirmed. An output is confirmed on a connection when a pipe that
//   persists its changes has stored it, or, on a pipe that keeps them in
//   memory, when its subscriber has saved a position at or after it (for a
//   reaction: when the reaction has confirmed it, R7). A producer forgets
//   an output only when it is confirmed.
// - R6. A source. A source that can read its outside system again from a
//   position (it pulls from a change log) saves nothing of its own: after a
//   restart it reads again after the last change that is confirmed. A
//   source that gets its changes pushed cannot ask for them again. It
//   answers "accepted" only for a change that is stored where a restart
//   does not lose it, so the pipe of its output persists its changes. A
//   pushed source whose pipe keeps the changes in memory loses the accepted
//   changes that were still in memory. Its next object begins a new
//   numbering (`data_flow`, F1), its subscriber is told that the source
//   began again, and nobody can say which changes were lost. The graph
//   makes no promise for such a path (`graph_topology`, T5).
// - R7. A reaction. The graph gives a reaction each change with an
//   identity that never changes: the numbering of its producer and the
//   position. The reaction confirms a change when it has delivered it to
//   its outside system ("handled"). The graph saves the confirmation where
//   a restart does not lose it. A change that was given and not confirmed
//   is given again after a restart, with the same identity. So the outside
//   system gets each change at least once, and it gets a change again only
//   when the process ended between the delivery and the saved
//   confirmation. The graph promises no more, because it cannot see the
//   outside system. The outside system has each change exactly once when
//   it drops a repeat by the identity, or when the delivery and the
//   confirmation are one write (`transaction.qnt`). A reaction that
//   confirms a change when it has only taken it ("accepted") promises
//   less: a restart loses what it had taken and not delivered.
// - R8. A component whose state does not outlive the process. After a
//   restart nothing of it is left: no state, no position and no saved
//   output. Its new object begins a new numbering of its output
//   (`changing_graph`, C1), and it is made whole in the way that its input
//   connection states (`data_flow`, F5). When that way is a replay from
//   the first change, it publishes every output again, and a reaction
//   after it gets the old changes with new identities: the outside system
//   can get an old change again, and dropping repeats by the identity does
//   not help. When that way is a starting state, it publishes only what
//   comes after the state, and a reaction after it never gets the outputs
//   that were not confirmed before the restart. Either way the path
//   promises nothing across a restart, and the reaction is told that its
//   producer began again (`data_flow`, F9). This model has the replay.
// - R9. The promise of a path is the weakest promise on it.
//   `graph_topology` (T5) names the connection that breaks "each change
//   once". This model shows what each weak part does at a restart.
//
// Where DrasiLib differs today. The code was compared with the rules on
// 2026-12-20. Confirmed in the code:
// - R5, the largest difference: on a pipe that keeps its changes in memory
//   a producer counts an output as delivered when the pipe has accepted
//   it, not when its subscriber has saved it.
//   `ContinuousModel::delivery_completed` is called "after every outgoing
//   branch accepted every envelope", which "is not downstream handling"
//   (lib/src/graph/component/contract.rs). There is one exception,
//   `confirms_on_handling` (lib/src/graph/engine/controller/wiring.rs): a
//   continuous model whose subscriber is a "handled" reaction with an
//   input that must deliver each change once, on a lossless pipe in
//   memory. On every other connection in memory a restart loses an output
//   that was accepted and not yet handled, and the producer does not
//   publish it again.
// - R2 and R3: a continuous model saves its state, its position and its
//   output in one write only when its store has them in one transaction
//   and its publication is atomic (`ComponentRecovery::transactional`,
//   lib/src/graph/recovery.rs; the switch ATOMIC_PUBLICATION of
//   `recovery_chain.qnt`). A continuous model that publishes in two writes
//   does not publish again after a restart between them: it refuses to go
//   on (`RecoveryError::PendingPublication`,
//   components/plugin-sdk/src/continuous_model/recovery.rs).
// - R6 is followed by the sources that get their changes pushed over a
//   network: with stored admission the caller is answered only after the
//   change is committed, and without it the change is queued in memory
//   first (components/network-common/src/durable.rs and ingress.rs).
// Reported by a reading of the code and not confirmed line by line:
// - R7: a reaction gets a change that it did not confirm again only with a
//   `DeliveryRunner` (lib/src/graph/delivery.rs), on a pipe that persists
//   its changes, or in the `confirms_on_handling` case. Another reaction
//   keeps no confirmation and gets nothing again.
// - R3: an output that is published again has the same position of its
//   producer and a new transport sequence.
// - R8: a continuous model whose state is in memory is made whole by a
//   starting state, not by the replay of this model.
// - R9: no promise is worked out for a path unless a component states a
//   requirement (`RecoveryRequirement`, lib/src/graph/recovery.rs).
//
// DrasiLib symbols that the rules are named after: `ReactionCompletion`
// (`Handled`, `Accepted`; components/contracts/src/wire/component_data.rs),
// `ContinuousModel::delivery_completed`
// (lib/src/graph/component/contract.rs), the output incarnation
// (lib/src/graph/incarnations.rs).
//
// Abstracted away: content (a change is its number in the order of the
// outside system, and a continuous model makes one output for each
// change); the capacity of a pipe (`data_flow`, F4); starts, stops and
// replacements of one component (`data_flow`, `changing_graph`); a write
// that the store neither confirms nor refuses (the restart that comes
// before or after a write covers both ends); how a reaction learns of a
// new numbering (`data_flow`, F9); a starting state (`starting_state.qnt`):
// a component whose state does not outlive the process is made whole here
// by a replay from the first change; time.
//
// Bounds: CHANGES changes of the outside system and MAX_RESTARTS restarts
// of the process, fixed by the instances at the end of the file. An
// instance whose continuous model does not keep its state has a source
// that replays and pipes that keep their changes in memory.

module process_restart {
  const CHANGES: int
  const MAX_RESTARTS: int
  // The source can read its outside system again from a position. Without
  // it the outside system pushes each change once.
  const SOURCE_REPLAYS: bool
  // The pipe from the source to the continuous model persists its changes.
  const INPUT_PERSISTED: bool
  // The store of the continuous model outlives the process.
  const MODEL_PERSISTS: bool
  // The pipe from the continuous model to the reaction persists its
  // changes.
  const OUTPUT_PERSISTED: bool
  // When the reaction confirms a change: "handled" or "accepted".
  const COMPLETION: str
  // The outside system of the reaction drops a repeat by its identity.
  const DROPS_REPEATS: bool

  pure val Handled = "handled"
  pure val Accepted = "accepted"

  pure val POSITIONS = 1.to(CHANGES)
  // The positions of the outputs of one numbering. A change that is pushed
  // again after a restart can be in the state once more for each restart.
  pure val MAX_OUTPUTS = CHANGES * (MAX_RESTARTS + 1)
  pure val OUTPUT_POSITIONS = 1.to(MAX_OUTPUTS)
  // An output of the continuous model: the numbering of its output, and the
  // position in that numbering.
  type Output = (int, int)
  pure val OUTPUTS: Set[Output] = tuples(0.to(MAX_RESTARTS), OUTPUT_POSITIONS)

  type State = {
    // The outside system of the source: the changes that it has made, and,
    // when it pushes them, the ones that the source answered as accepted.
    made: int,
    answered: int,
    // The source: the numbering of its output, the change before the first
    // of that numbering, and the last change that it put in its pipe.
    sourceNumbering: int,
    sourceBase: int,
    sent: int,
    inPipe: Set[int],
    // The continuous model, in memory: the change that it has taken and
    // not saved (0 is none), and the outputs that it published since the
    // last restart.
    holding: int,
    published: Set[int],
    // The continuous model, on its store: how many times the effect of each
    // change is in its state, its position on its input, the position at
    // which it last began to follow the source, the numbering of the source
    // that the position belongs to, the position of its last output, its
    // saved outputs that are not confirmed, and the numbering of its
    // output.
    applied: int -> int,
    position: int,
    since: int,
    inputNumbering: int,
    produced: int,
    outbox: Set[int],
    numbering: int,
    outPipe: Set[Output],
    // The reaction, in memory: what it has taken, and what it has
    // delivered, since the last restart.
    taken: Set[Output],
    delivered: Set[Output],
    // The graph's record of what the reaction confirmed.
    confirmed: Set[Output],
    // The outside system of the reaction: how many times it has each
    // change.
    effects: Output -> int,
    restarts: int,
    // Monitors. The change that each output is for (0 is none).
    cause: Output -> int,
    everTaken: Set[int],
    everPublished: Set[Output],
    takenAgain: bool,
    publishedAgain: bool,
    repeatDropped: bool,
    outOfOrder: bool,
    toldSourceBeganAgain: int,
    restartedWhileHolding: bool,
    restartedWithAcceptedWaiting: bool,
  }

  var s: State

  pure def lowest(positions: Set[int]): int = positions.fold(MAX_OUTPUTS + 1, (m, a) => if (a < m) a else m)
  pure def highest(positions: Set[int]): int = positions.fold(0, (m, a) => if (a > m) a else m)

  // The changes that the source has accepted from its outside system. A
  // source that replays has nothing to accept: its outside system keeps
  // every change that it made.
  def accepted: int = if (SOURCE_REPLAYS) s.made else s.answered

  // An accepted change is nowhere: not in the state, not in the pipe, not
  // held, and the source will not read it again.
  def lost(k: int): bool = and {
    k <= accepted,
    s.applied.get(k) == 0,
    not(s.inPipe.contains(k)),
    s.holding != k,
    not(SOURCE_REPLAYS and k > s.sent),
  }

  // The continuous model follows an earlier numbering of the source.
  def stale: bool = s.inputNumbering != s.sourceNumbering

  action init = all {
    s' = {
      made: 0, answered: 0, sourceNumbering: 0, sourceBase: 0, sent: 0, inPipe: Set(),
      holding: 0, published: Set(),
      applied: POSITIONS.mapBy(k => 0), position: 0, since: 0, inputNumbering: 0, produced: 0, outbox: Set(),
      numbering: 0,
      outPipe: Set(), taken: Set(), delivered: Set(), confirmed: Set(),
      effects: OUTPUTS.mapBy(o => 0), restarts: 0, cause: OUTPUTS.mapBy(o => 0),
      everTaken: Set(), everPublished: Set(), takenAgain: false, publishedAgain: false, repeatDropped: false,
      outOfOrder: false, toldSourceBeganAgain: 0, restartedWhileHolding: false, restartedWithAcceptedWaiting: false,
    },
  }

  // ------------------------------------------------------------------
  // The source
  // ------------------------------------------------------------------

  // The outside system makes a change.
  action make = all {
    s.made < CHANGES,
    s' = { ...s, made: s.made + 1 },
  }

  // R6: a source that replays reads the next change.
  action read = {
    val k = s.sent + 1
    all {
      SOURCE_REPLAYS,
      k <= s.made,
      s' = { ...s, sent: k, inPipe: s.inPipe.union(Set(k)) },
    }
  }

  // R6: the outside system pushes its next change, and the source puts it
  // in its pipe.
  action store = {
    val k = s.answered + 1
    all {
      not(SOURCE_REPLAYS),
      k <= s.made,
      s.sent < k,
      s' = { ...s, sent: k, inPipe: s.inPipe.union(Set(k)) },
    }
  }

  // R6: the source answers that the change is accepted. After a restart a
  // pipe that persists still has the change, so the source answers the
  // push that comes again and stores nothing twice.
  action answer = all {
    not(SOURCE_REPLAYS),
    s.sent == s.answered + 1,
    s' = { ...s, answered: s.sent },
  }

  // ------------------------------------------------------------------
  // The continuous model
  // ------------------------------------------------------------------

  // R4: it takes the change after its saved position.
  action take = {
    val k = s.position + 1
    all {
      not(stale),
      s.holding == 0,
      s.inPipe.contains(k),
      s' = { ...s,
        holding: k,
        inPipe: if (INPUT_PERSISTED) s.inPipe else s.inPipe.exclude(Set(k)),
        takenAgain: s.takenAgain or s.everTaken.contains(k),
        everTaken: s.everTaken.union(Set(k)),
      },
    }
  }

  // R2: one write for the state, the position and the output.
  action save = {
    val k = s.holding
    val q = s.produced + 1
    all {
      k != 0,
      s' = { ...s,
        holding: 0,
        applied: s.applied.set(k, s.applied.get(k) + 1),
        position: k,
        produced: q,
        outbox: s.outbox.union(Set(q)),
        cause: s.cause.set((s.numbering, q), k),
      },
    }
  }

  // R5: a pipe that persists drops what its subscriber has saved.
  action acknowledgeInput = all {
    INPUT_PERSISTED,
    s.inPipe.exists(k => k <= s.position),
    s' = { ...s, inPipe: s.inPipe.filter(k => k > s.position) },
  }

  // R6: the continuous model is told that its source began again.
  action sourceBeganAgain = all {
    stale,
    s.holding == 0,
    s' = { ...s,
      inputNumbering: s.sourceNumbering,
      position: s.sourceBase,
      since: s.sourceBase,
      toldSourceBeganAgain: s.toldSourceBeganAgain + 1,
    },
  }

  // R3: it publishes its lowest saved output that it has not published
  // since the last restart. A pipe that persists, and the graph's record,
  // know an output that comes again.
  action publish = {
    val waiting = s.outbox.exclude(s.published)
    val q = lowest(waiting)
    val o = (s.numbering, q)
    all {
      waiting != Set(),
      s' = { ...s,
        published: s.published.union(Set(q)),
        outPipe: if (s.outPipe.contains(o) or s.confirmed.contains(o)) s.outPipe else s.outPipe.union(Set(o)),
        publishedAgain: s.publishedAgain or s.everPublished.contains(o),
        everPublished: s.everPublished.union(Set(o)),
      },
    }
  }

  // R5: a pipe that persists has stored the output, so the continuous
  // model forgets it.
  action release = {
    nondet q = OUTPUT_POSITIONS.oneOf()
    all {
      OUTPUT_PERSISTED,
      s.outbox.contains(q),
      s.published.contains(q),
      s' = { ...s, outbox: s.outbox.exclude(Set(q)) },
    }
  }

  // ------------------------------------------------------------------
  // The reaction
  // ------------------------------------------------------------------

  // R7: the graph gives the reaction the lowest output in its pipe that it
  // has not confirmed.
  action give = {
    nondet o = OUTPUTS.oneOf()
    all {
      s.outPipe.contains(o),
      not(s.taken.contains(o)),
      not(s.confirmed.contains(o)),
      not(s.outPipe.exists(x => x._1 == o._1 and x._2 < o._2 and not(s.taken.contains(x)))),
      s' = { ...s,
        taken: s.taken.union(Set(o)),
        outPipe: if (OUTPUT_PERSISTED) s.outPipe else s.outPipe.exclude(Set(o)),
      },
    }
  }

  // R7: the reaction delivers the change to its outside system.
  action deliver = {
    nondet o = OUTPUTS.oneOf()
    val first = s.effects.get(o) == 0
    all {
      s.taken.contains(o),
      not(s.delivered.contains(o)),
      not(s.taken.exists(x => x._1 == o._1 and x._2 < o._2 and not(s.delivered.contains(x)))),
      s' = { ...s,
        delivered: s.delivered.union(Set(o)),
        effects: if (DROPS_REPEATS and not(first)) s.effects else s.effects.set(o, s.effects.get(o) + 1),
        repeatDropped: s.repeatDropped or (DROPS_REPEATS and not(first)),
        outOfOrder: s.outOfOrder or (first and OUTPUTS.exists(x => x._1 == o._1 and x._2 > o._2 and s.effects.get(x) > 0)),
      },
    }
  }

  // R7 and R5: the reaction confirms, and the graph saves the
  // confirmation. With a pipe that keeps its changes in memory the
  // confirmation is saved with the continuous model's output, which the
  // model then forgets.
  action confirm = {
    nondet o = OUTPUTS.oneOf()
    all {
      not(s.confirmed.contains(o)),
      if (COMPLETION == Handled) s.delivered.contains(o) else s.taken.contains(o),
      s' = { ...s,
        confirmed: s.confirmed.union(Set(o)),
        outPipe: s.outPipe.exclude(Set(o)),
        outbox: if (OUTPUT_PERSISTED or o._1 != s.numbering) s.outbox else s.outbox.exclude(Set(o._2)),
      },
    }
  }

  // ------------------------------------------------------------------
  // The restart
  // ------------------------------------------------------------------

  // R1, R6 and R8.
  action restart = {
    val sourceKeeps = SOURCE_REPLAYS or INPUT_PERSISTED
    val sourceNumbering = if (sourceKeeps) s.sourceNumbering else s.sourceNumbering + 1
    val inPipe: Set[int] = if (INPUT_PERSISTED) s.inPipe else Set()
    val position = if (MODEL_PERSISTS) s.position else 0
    all {
      s.restarts < MAX_RESTARTS,
      s' = { ...s,
        restarts: s.restarts + 1,
        sourceNumbering: sourceNumbering,
        sourceBase: if (sourceKeeps) s.sourceBase else s.answered,
        sent:
          if (SOURCE_REPLAYS) highest(inPipe.union(Set(position)))
          else if (INPUT_PERSISTED) s.sent
          else s.answered,
        inPipe: inPipe,
        holding: 0,
        published: Set(),
        applied: if (MODEL_PERSISTS) s.applied else POSITIONS.mapBy(k => 0),
        position: position,
        since: if (MODEL_PERSISTS) s.since else 0,
        inputNumbering: if (MODEL_PERSISTS) s.inputNumbering else sourceNumbering,
        produced: if (MODEL_PERSISTS) s.produced else 0,
        outbox: if (MODEL_PERSISTS) s.outbox else Set(),
        numbering: if (MODEL_PERSISTS) s.numbering else s.numbering + 1,
        outPipe: if (OUTPUT_PERSISTED) s.outPipe else Set(),
        taken: Set(),
        delivered: Set(),
        confirmed: if (OUTPUT_PERSISTED or MODEL_PERSISTS) s.confirmed else Set(),
        restartedWhileHolding: s.restartedWhileHolding or s.holding != 0,
        restartedWithAcceptedWaiting: s.restartedWithAcceptedWaiting
          or POSITIONS.exists(k => k <= accepted and s.applied.get(k) == 0),
      },
    }
  }

  action step = any {
    make, read, store, answer,
    take, save, acknowledgeInput, sourceBeganAgain, publish, release,
    give, deliver, confirm,
    restart,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // R6: no change that the source accepted is lost.
  val noAcceptedChangeIsLost = POSITIONS.forall(k => not(lost(k)))

  // R2 and R4: the state has the effect of a change at most once.
  val stateHasEachChangeOnce = POSITIONS.forall(k => s.applied.get(k) <= 1)

  // R4: the state has every change from the point at which the continuous
  // model began to follow its source up to its position, and none after
  // it.
  val stateHasNoGap = POSITIONS.forall(k => and {
    (k > s.since and k <= s.position) implies s.applied.get(k) == 1,
    k > s.position implies s.applied.get(k) == 0,
  })

  // R2: the state and the output are one write: the saved outputs are as
  // many as the effects in the state.
  val stateAndOutputAreOneWrite = s.produced == POSITIONS.fold(0, (n, k) => n + s.applied.get(k))

  // R3 and R5: every output is saved, is stored by its pipe, or is
  // confirmed.
  val everyOutputIsKeptUntilConfirmed = OUTPUT_POSITIONS.forall(q => q <= s.produced implies or {
    s.outbox.contains(q),
    s.outPipe.contains((s.numbering, q)),
    s.confirmed.contains((s.numbering, q)),
  })

  // An output is outside the continuous model: in its pipe, at the
  // reaction, confirmed, or at the outside system.
  def outside(o: Output): bool = or {
    s.outPipe.contains(o), s.taken.contains(o), s.confirmed.contains(o), s.effects.get(o) > 0,
  }

  // R3: no output is outside the continuous model before it is saved.
  val noOutputBeforeItIsSaved = OUTPUTS.forall(o => outside(o) implies or {
    o._1 < s.numbering,
    o._1 == s.numbering and o._2 <= s.produced,
  })

  // R7: a change that a "handled" reaction confirmed is at the outside
  // system.
  val confirmedWasDelivered = OUTPUTS.forall(o => s.confirmed.contains(o) implies s.effects.get(o) > 0)

  // R7: the outside system gets an output again only after a restart.
  val repeatOnlyAfterARestart = OUTPUTS.forall(o => s.effects.get(o) <= 1 + s.restarts)

  // R7: an outside system that drops repeats has each output once.
  val outsideSystemHasEachOutputOnce = OUTPUTS.forall(o => s.effects.get(o) <= 1)

  // How many times the outside system has the change `k`, under any
  // identity.
  def timesOutside(k: int): int = OUTPUTS.fold(0, (n, o) => if (s.cause.get(o) == k) n + s.effects.get(o) else n)

  // R9: on a path without a weak part, the outside system has each change
  // of the source at most once.
  val outsideSystemHasEachChangeOnce = POSITIONS.forall(k => timesOutside(k) <= 1)

  // R4 and R7: the outside system gets the outputs of one numbering in
  // their order.
  val deliveredInOrder = not(s.outOfOrder)

  // Every change is through: the state has it, and every output is
  // confirmed.
  val through: bool = and {
    s.made == CHANGES,
    s.position == CHANGES,
    s.holding == 0,
    s.outbox == Set(),
    s.outPipe == Set(),
    OUTPUT_POSITIONS.forall(q => q <= s.produced implies s.confirmed.contains((s.numbering, q))),
  }

  // When every change is through, the state has each change once and the
  // outside system has each change.
  val throughMeansEachChangeOnce = through implies POSITIONS.forall(k => and {
    s.applied.get(k) == 1,
    OUTPUTS.exists(o => o._1 == s.numbering and s.cause.get(o) == k and s.effects.get(o) > 0),
  })

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  val witnessNoThroughAfterEveryRestart = not(through and s.restarts == MAX_RESTARTS)
  val witnessNoRestartWhileAChangeIsHeld = not(s.restartedWhileHolding)
  val witnessNoRestartWithAnAcceptedChangeWaiting = not(s.restartedWithAcceptedWaiting)
  val witnessNoChangeTakenAgain = not(s.takenAgain)
  val witnessNoOutputPublishedAgain = not(s.publishedAgain)
  val witnessNoConfirmationAfterARestart = not(s.restarts > 0 and s.confirmed != Set())
  val witnessNoRepeatAtTheOutsideSystem = OUTPUTS.forall(o => s.effects.get(o) <= 1)
  val witnessNoChangeTwiceAtTheOutsideSystem = POSITIONS.forall(k => timesOutside(k) <= 1)
  val witnessNoChangeTwiceInTheState = POSITIONS.forall(k => s.applied.get(k) <= 1)
  val witnessNoRepeatDropped = not(s.repeatDropped)
  val witnessNoAcceptedChangeLost = not(POSITIONS.exists(k => lost(k)))
  val witnessNoSourceBeganAgain = s.toldSourceBeganAgain == 0
  val witnessNoConfirmedAndNeverDelivered =
    not(through and OUTPUTS.exists(o => s.confirmed.contains(o) and s.effects.get(o) == 0))
  val witnessNoOldChangeUnderANewIdentity = not(OUTPUTS.exists(a => OUTPUTS.exists(b => and {
    a._1 < b._1, s.cause.get(a) != 0, s.cause.get(a) == s.cause.get(b), s.effects.get(a) > 0, s.effects.get(b) > 0,
  })))
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// `orders` replays, `big-orders` keeps its state on a store that outlives
// the process, the pipes keep their changes in memory, and `email`
// confirms what it has delivered. The outside system of `email` does not
// drop repeats.
// check: process_restart_chain invariant noAcceptedChangeIsLost holds
// check: process_restart_chain invariant stateHasEachChangeOnce holds
// check: process_restart_chain invariant stateHasNoGap holds
// check: process_restart_chain invariant stateAndOutputAreOneWrite holds
// check: process_restart_chain invariant everyOutputIsKeptUntilConfirmed holds
// check: process_restart_chain invariant noOutputBeforeItIsSaved holds
// check: process_restart_chain invariant confirmedWasDelivered holds
// check: process_restart_chain invariant repeatOnlyAfterARestart holds
// check: process_restart_chain invariant deliveredInOrder holds
// check: process_restart_chain invariant throughMeansEachChangeOnce holds
// check: process_restart_chain invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: process_restart_chain invariant witnessNoRestartWhileAChangeIsHeld violated -- witness
// check: process_restart_chain invariant witnessNoChangeTakenAgain violated -- witness
// check: process_restart_chain invariant witnessNoOutputPublishedAgain violated -- witness
// check: process_restart_chain invariant witnessNoConfirmationAfterARestart violated -- witness
// check: process_restart_chain invariant witnessNoRepeatAtTheOutsideSystem violated -- witness: the process ended between a delivery and its saved confirmation, and the outside system got the mail again
// check: process_restart_chain invariant witnessNoChangeTwiceAtTheOutsideSystem violated -- witness
module process_restart_chain {
  import process_restart(
    CHANGES = 2,
    MAX_RESTARTS = 2,
    SOURCE_REPLAYS = true,
    INPUT_PERSISTED = false,
    MODEL_PERSISTS = true,
    OUTPUT_PERSISTED = false,
    COMPLETION = "handled",
    DROPS_REPEATS = false
  ).*
}

// The same chain with pipes that persist their changes and an outside
// system that drops repeats.
// check: process_restart_once invariant noAcceptedChangeIsLost holds
// check: process_restart_once invariant stateHasEachChangeOnce holds
// check: process_restart_once invariant stateHasNoGap holds
// check: process_restart_once invariant stateAndOutputAreOneWrite holds
// check: process_restart_once invariant everyOutputIsKeptUntilConfirmed holds
// check: process_restart_once invariant noOutputBeforeItIsSaved holds
// check: process_restart_once invariant confirmedWasDelivered holds
// check: process_restart_once invariant repeatOnlyAfterARestart holds
// check: process_restart_once invariant deliveredInOrder holds
// check: process_restart_once invariant throughMeansEachChangeOnce holds
// check: process_restart_once invariant outsideSystemHasEachOutputOnce holds
// check: process_restart_once invariant outsideSystemHasEachChangeOnce holds
// check: process_restart_once invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: process_restart_once invariant witnessNoRestartWhileAChangeIsHeld violated -- witness
// check: process_restart_once invariant witnessNoChangeTakenAgain violated -- witness
// check: process_restart_once invariant witnessNoOutputPublishedAgain violated -- witness
// check: process_restart_once invariant witnessNoRepeatDropped violated -- witness: the mail came again with the same identity, and the outside system dropped it
module process_restart_once {
  import process_restart(
    CHANGES = 2,
    MAX_RESTARTS = 2,
    SOURCE_REPLAYS = true,
    INPUT_PERSISTED = true,
    MODEL_PERSISTS = true,
    OUTPUT_PERSISTED = true,
    COMPLETION = "handled",
    DROPS_REPEATS = true
  ).*
}

// The orders are pushed to `orders`, whose pipe persists them.
// check: process_restart_pushed invariant noAcceptedChangeIsLost holds
// check: process_restart_pushed invariant stateHasEachChangeOnce holds
// check: process_restart_pushed invariant stateHasNoGap holds
// check: process_restart_pushed invariant stateAndOutputAreOneWrite holds
// check: process_restart_pushed invariant everyOutputIsKeptUntilConfirmed holds
// check: process_restart_pushed invariant noOutputBeforeItIsSaved holds
// check: process_restart_pushed invariant confirmedWasDelivered holds
// check: process_restart_pushed invariant repeatOnlyAfterARestart holds
// check: process_restart_pushed invariant deliveredInOrder holds
// check: process_restart_pushed invariant throughMeansEachChangeOnce holds
// check: process_restart_pushed invariant outsideSystemHasEachOutputOnce holds
// check: process_restart_pushed invariant outsideSystemHasEachChangeOnce holds
// check: process_restart_pushed invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: process_restart_pushed invariant witnessNoRestartWithAnAcceptedChangeWaiting violated -- witness
// check: process_restart_pushed invariant witnessNoRepeatDropped violated -- witness
module process_restart_pushed {
  import process_restart(
    CHANGES = 2,
    MAX_RESTARTS = 2,
    SOURCE_REPLAYS = false,
    INPUT_PERSISTED = true,
    MODEL_PERSISTS = true,
    OUTPUT_PERSISTED = false,
    COMPLETION = "handled",
    DROPS_REPEATS = true
  ).*
}

// The orders are pushed to `orders`, whose pipe keeps them in memory.
// check: process_restart_pushed_memory invariant stateAndOutputAreOneWrite holds
// check: process_restart_pushed_memory invariant everyOutputIsKeptUntilConfirmed holds
// check: process_restart_pushed_memory invariant noOutputBeforeItIsSaved holds
// check: process_restart_pushed_memory invariant confirmedWasDelivered holds
// check: process_restart_pushed_memory invariant repeatOnlyAfterARestart holds
// check: process_restart_pushed_memory invariant outsideSystemHasEachOutputOnce holds
// check: process_restart_pushed_memory invariant deliveredInOrder holds
// check: process_restart_pushed_memory invariant witnessNoAcceptedChangeLost violated -- witness: an order that the source answered as accepted was in memory at the restart, and it is lost
// check: process_restart_pushed_memory invariant witnessNoSourceBeganAgain violated -- witness
// check: process_restart_pushed_memory invariant witnessNoChangeTwiceInTheState violated -- witness: an order that was saved and not yet answered is pushed again after the restart, and the state has it twice
// check: process_restart_pushed_memory invariant witnessNoChangeTwiceAtTheOutsideSystem violated -- witness: that order comes with a new identity, so the outside system gets its mail twice
module process_restart_pushed_memory {
  import process_restart(
    CHANGES = 2,
    MAX_RESTARTS = 2,
    SOURCE_REPLAYS = false,
    INPUT_PERSISTED = false,
    MODEL_PERSISTS = true,
    OUTPUT_PERSISTED = false,
    COMPLETION = "handled",
    DROPS_REPEATS = true
  ).*
}

// `big-orders` keeps its state in memory.
// check: process_restart_memory_model invariant noAcceptedChangeIsLost holds
// check: process_restart_memory_model invariant stateHasEachChangeOnce holds
// check: process_restart_memory_model invariant stateHasNoGap holds
// check: process_restart_memory_model invariant stateAndOutputAreOneWrite holds
// check: process_restart_memory_model invariant everyOutputIsKeptUntilConfirmed holds
// check: process_restart_memory_model invariant noOutputBeforeItIsSaved holds
// check: process_restart_memory_model invariant confirmedWasDelivered holds
// check: process_restart_memory_model invariant repeatOnlyAfterARestart holds
// check: process_restart_memory_model invariant outsideSystemHasEachOutputOnce holds
// check: process_restart_memory_model invariant deliveredInOrder holds
// check: process_restart_memory_model invariant throughMeansEachChangeOnce holds
// check: process_restart_memory_model invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: process_restart_memory_model invariant witnessNoOldChangeUnderANewIdentity violated -- witness: the state is built again after the restart, and the outside system gets the mail for an old order under a new identity
// check: process_restart_memory_model invariant witnessNoChangeTwiceAtTheOutsideSystem violated -- witness
module process_restart_memory_model {
  import process_restart(
    CHANGES = 2,
    MAX_RESTARTS = 2,
    SOURCE_REPLAYS = true,
    INPUT_PERSISTED = false,
    MODEL_PERSISTS = false,
    OUTPUT_PERSISTED = false,
    COMPLETION = "handled",
    DROPS_REPEATS = true
  ).*
}

// `email` confirms a change when it has taken it.
// check: process_restart_accepted invariant noAcceptedChangeIsLost holds
// check: process_restart_accepted invariant stateHasEachChangeOnce holds
// check: process_restart_accepted invariant stateHasNoGap holds
// check: process_restart_accepted invariant stateAndOutputAreOneWrite holds
// check: process_restart_accepted invariant everyOutputIsKeptUntilConfirmed holds
// check: process_restart_accepted invariant noOutputBeforeItIsSaved holds
// check: process_restart_accepted invariant repeatOnlyAfterARestart holds
// check: process_restart_accepted invariant outsideSystemHasEachOutputOnce holds
// check: process_restart_accepted invariant outsideSystemHasEachChangeOnce holds
// check: process_restart_accepted invariant deliveredInOrder holds
// check: process_restart_accepted invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: process_restart_accepted invariant witnessNoConfirmedAndNeverDelivered violated -- witness: the reaction confirmed a change that it had only taken, the process ended, and the mail is never sent
module process_restart_accepted {
  import process_restart(
    CHANGES = 2,
    MAX_RESTARTS = 2,
    SOURCE_REPLAYS = true,
    INPUT_PERSISTED = false,
    MODEL_PERSISTS = true,
    OUTPUT_PERSISTED = false,
    COMPLETION = "accepted",
    DROPS_REPEATS = true
  ).*
}
