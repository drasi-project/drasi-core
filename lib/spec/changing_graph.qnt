// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// A changing graph with data flowing through it: the component states of
// `component_state.qnt`, with the data flow rules of `data_flow.qnt` on every
// connection.
//
// This model states a design, like the two models it joins. It imports
// `component_state` whole: every step of a component, of the graph and every
// request is that model's own action. It adds a stream of changes for each
// component and a subscription for each connection, and it adds one
// condition to one lifecycle step: a stop that drains returns only when the
// component has taken what it can pass on.
//
// What it describes:
// - A source publishes while it is Running. A component with inputs takes a
//   change from a pipe while it is Running, and while it is Stopping with
//   `StopMode::Drain`. A component with inputs and subscribers publishes one
//   change for each change it takes, in the same step.
// - An edge is on while its subscriber is Starting, Running, Quiescing or
//   Quiesced (rule F3 of `data_flow`). A durable pipe keeps changes whenever
//   its subscriber is in the graph.
// - A lossless pipe that is on and full makes its producer wait (F4).
// - A subscriber is made whole before it takes a later change (F5), by a
//   replay, a starting state or a report of what it missed.
// - A component either keeps its state and the numbering of its output when
//   its object is replaced, or it loses both. One that loses them begins a
//   new numbering (F9) and must be made whole on every input again. A
//   component that was removed and added again begins again in the same way.
// - C1. A component whose view of an input is replaced (by a starting state,
//   or after a reset) begins a new numbering of its own output, so its
//   subscribers are made whole in turn. DrasiLib plans this as a cascade of
//   rebuilds (`cascade_rebuilds`, lib/AGENTS.md).
// - C2. A removal lets the subscribers that take go first. A component that
//   is removed while it runs is stopped with a drain (C3), so it takes what
//   it can pass on. A removed producer is deleted only when no subscriber
//   that takes (one that is Running, or that a stop drains) still has a
//   change of it that it can take. A subscriber that does not take does not
//   hold the removal back. What a pipe still holds when its producer or its
//   subscriber is deleted is thrown away
//   (`ConfigurationChange::erased_unread`).
// - C3. A stop that drains finishes what the component can pass on. The
//   component takes a change only while it can also publish for it. What it
//   has not taken stays in its pipe, and it catches up at its next start.
//   So a component after it that is paused cannot hold its stop.
// - C4. A lossless pipe may state a limit (CUT_OFF). When its subscriber
//   holds the producer for longer than the limit, the pipe cuts the
//   subscriber off: the producer skips it until it takes again, and it then
//   catches up (F5). The model does not count time: the limit may end at any
//   moment while the pipe is full.
// - C5. "Cannot publish" is part of a component's health, apart from its
//   state: a Running component whose pipe to a subscriber that is not
//   started is full. The graph's change status does not show it. It is in
//   what needs fixing (C6).
// - C6. What needs fixing, with the data. What `component_state` answers
//   holds here too: every component that does not run has a cause, and the
//   request that fixes a problem is valid. A Running component that cannot
//   publish also needs fixing. The graph names the subscriber whose full
//   pipe holds it, and that subscriber's own wait has a cause. Nothing
//   needs fixing when no component has a problem to fix and no Running
//   component is held. Only then does Settled mean that work that waits can
//   go on.
//
// What comes from the topology (`graph_topology.qnt`) is fixed by each
// instance: which connections exist, whether each pipe is lossless or
// durable, how each subscriber catches up (the `catchUp` of its connection,
// rule T6: a pipe that keeps the changes, in memory or persisted, is DURABLE
// here, and the three other ways are RETURN), which pipes state a limit
// (the `limit` of a connection is CUT_OFF here) and which components keep
// their state. The matching of requirements is not run again here, and a
// connection is not added or removed apart from its subscriber. No model
// has a restart of the process, so a pipe that keeps changes in memory and
// one that persists them behave alike here.
//
// Abstracted away: everything `component_state` and `data_flow` abstract
// away; a source publishes CHANGES changes in each numbering and no
// component publishes more; a component's state and its output identity are
// kept or lost together; a removal keeps nothing of the component. A
// connection with no way to catch up is not modelled: the check refuses it
// (`graph_topology`, T6).
//
// Bounds: the bounds of `component_state`, the requests that an instance
// allows (ALLOWED), CHANGES and CAPACITY, fixed by the instances at the end
// of the file.
module changing_graph {
  const N: int
  const INPUTS: Set[(int, int)]
  const AUTO_START: Set[int]
  const RETRY_LIMIT: int
  const MAX_REQUESTS: int
  const MAX_FAULTS: int
  // The kinds of request that the instance explores: "start", "stop",
  // "pause", "restart", "replace", "remove", "retry", "shutdown".
  const ALLOWED: Set[str]
  const LOSSLESS: Set[(int, int)]
  const DURABLE: Set[(int, int)]
  // How the subscriber of each connection is made whole: "replay",
  // "startingState" or "changesOnly".
  const RETURN: (int, int) -> str
  // The components that keep their state and the numbering of their output
  // when their object is replaced.
  const KEEPS_STATE: Set[int]
  // The lossless pipes that cut their subscriber off when it holds the
  // producer for longer than the pipe's limit (C4).
  const CUT_OFF: Set[(int, int)]
  const CAPACITY: int
  const CHANGES: int

  import component_state(
    N = N, INPUTS = INPUTS, MISFITS = Set(), USES = Set(), AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
  ) as L from "./component_state"

  type Stream = { published: int, numbering: int, alive: bool }
  type Link = {
    next: int,
    pipe: Set[int],
    view: Set[int],
    reported: Set[int],
    stale: bool,
    resets: int,
    discarded: bool,
    seeded: bool,
    replayed: bool,
    // The pipe has cut the subscriber off, and whether it ever did.
    cut: bool,
    wasCut: bool,
  }
  type Data = { streams: int -> Stream, links: (int, int) -> Link }

  var streams: int -> Stream
  var links: (int, int) -> Link

  pure val COMPS = 0.to(N - 1)
  pure def inputsOf(c: int): Set[(int, int)] = INPUTS.filter(e => e._2 == c)
  pure def outputsOf(c: int): Set[(int, int)] = INPUTS.filter(e => e._1 == c)
  pure val SOURCES = COMPS.filter(c => inputsOf(c) == Set())
  pure val PRODUCERS = COMPS.filter(c => outputsOf(c) != Set())
  // The components that publish what they take.
  pure val RELAYS = PRODUCERS.exclude(SOURCES)
  pure def lowest(positions: Set[int]): int = positions.fold(CHANGES + 2, (m, a) => if (a < m) a else m)
  pure val FRESH: Link = { next: 1, pipe: Set(), view: Set(), reported: Set(), stale: false,
    resets: 0, discarded: false, seeded: false, replayed: false, cut: false, wasCut: false }

  def state(c: int): str = L::comp(c).state
  def inGraph(c: int): bool = state(c) != L::NotInGraph

  // ------------------------------------------------------------------
  // What a change of a component does to the data
  // ------------------------------------------------------------------

  // The streams as they are in the current state of the components. A
  // removed component's stream ends. A disposed object's stream begins a new
  // numbering unless the component keeps its state (F9).
  val STREAMS: int -> Stream = COMPS.mapBy(c => {
    val x = streams.get(c)
    if (not(inGraph(c)))
      { published: 0, numbering: if (x.alive or x.published > 0) x.numbering + 1 else x.numbering, alive: false }
    else if (x.alive and not(L::comp(c).object))
      (if (KEEPS_STATE.contains(c)) { ...x, alive: false }
       else { published: 0, numbering: x.numbering + 1, alive: false })
    else if (not(x.alive) and L::comp(c).object) { ...x, alive: true }
    else x
  })

  // The subscriptions as they are in the current state of the components.
  // C2: a removed subscriber's subscription ends. F9: a new numbering empties
  // the pipe and makes the subscriber's view stale.
  // The object of the component was disposed since the last step, and the
  // component does not keep its state.
  def lostState(c: int): bool =
    streams.get(c).alive and not(L::comp(c).object) and not(KEEPS_STATE.contains(c)) and inGraph(c)

  val LINKS: (int, int) -> Link = INPUTS.mapBy(e => {
    val x = links.get(e)
    val y = if (STREAMS.get(e._1).numbering != streams.get(e._1).numbering)
        { ...x, pipe: Set(), next: 1, cut: false, stale: x.stale or x.view != Set() or x.reported != Set() }
      else x
    // The subscriber lost what it took: it must be made whole from the start.
    val z = if (lostState(e._2)) { ...y, next: 1, stale: y.stale or y.view != Set() or y.reported != Set() } else y
    if (not(inGraph(e._2))) { ...FRESH, discarded: x.discarded or x.pipe != Set() }
    // C2: the producer was deleted with changes still in the pipe.
    else if (not(inGraph(e._1)) and x.pipe != Set()) { ...z, discarded: true }
    else z
  })

  // ------------------------------------------------------------------
  // Edges and pipes
  // ------------------------------------------------------------------

  // F3.
  def on(e: (int, int)): bool = or {
    DURABLE.contains(e) and inGraph(e._2),
    L::ACTIVE.contains(state(e._2)),
  }
  pure def full(ls: (int, int) -> Link, e: (int, int)): bool = ls.get(e).pipe.size() >= CAPACITY
  // F4: a lossless pipe that is on and full makes the producer wait, unless
  // it has cut its subscriber off (C4).
  def waits(ls: (int, int) -> Link, c: int): bool =
    outputsOf(c).exists(e => on(e) and LOSSLESS.contains(e) and full(ls, e) and not(ls.get(e).cut))

  // The component publishes its next change on every edge that is on and
  // whose subscriber is not cut off.
  def published(ss: int -> Stream, ls: (int, int) -> Link, c: int): Data = {
    val position = ss.get(c).published + 1
    {
      streams: ss.set(c, { ...ss.get(c), published: position }),
      links: INPUTS.mapBy(e =>
        if (e._1 != c or not(on(e)) or ls.get(e).cut) ls.get(e)
        else if (full(ls, e)) { ...ls.get(e), pipe: ls.get(e).pipe.exclude(Set(lowest(ls.get(e).pipe))).union(Set(position)) }
        else { ...ls.get(e), pipe: ls.get(e).pipe.union(Set(position)) }),
    }
  }

  // The number of changes that the component has the effect of.
  pure def contents(ls: (int, int) -> Link, c: int): int =
    inputsOf(c).fold(0, (n, e) => n + ls.get(e).view.size())

  // C1: the component begins a new numbering of its output. The numbering
  // begins with what the component now holds.
  pure def renumbered(ss: int -> Stream, ls: (int, int) -> Link, c: int): Data = {
    streams: ss.set(c, { ...ss.get(c), published: contents(ls, c), numbering: ss.get(c).numbering + 1 }),
    links: INPUTS.mapBy(e =>
      if (e._1 != c) ls.get(e)
      else { ...ls.get(e), pipe: Set(), next: 1, cut: false,
        stale: ls.get(e).stale or ls.get(e).view != Set() or ls.get(e).reported != Set() }),
  }

  def hole(e: (int, int)): bool =
    LINKS.get(e).next <= STREAMS.get(e._1).published and not(LINKS.get(e).pipe.contains(LINKS.get(e).next))
  def needsReturn(e: (int, int)): bool = LINKS.get(e).stale or hole(e)
  def takeable(e: (int, int)): bool = not(LINKS.get(e).stale) and LINKS.get(e).pipe.contains(LINKS.get(e).next)

  // A component takes input while it is Running, and while a stop drains it.
  def mayTake(c: int): bool = or {
    state(c) == L::Running,
    state(c) == L::Stopping and L::stopMode(L::comp(c)) == L::Drain,
  }
  // A component that publishes for each change it takes can do so now.
  def mayPublish(c: int): bool =
    RELAYS.contains(c) implies (not(waits(LINKS, c)) and STREAMS.get(c).published <= CHANGES)
  // C3: a stop that drains returns when the component has taken what it can
  // pass on.
  def finished(c: int): bool =
    L::stopMode(L::comp(c)) == L::Abort or inputsOf(c).forall(e => not(takeable(e)) or not(mayPublish(c)))

  // C2: the subscriber of `e` takes, and has a change that it can take.
  def takesFirst(e: (int, int)): bool = mayTake(e._2) and takeable(e) and mayPublish(e._2)
  // C2: a removed producer is deleted only when no subscriber that takes
  // still has a change of it to take.
  def removalMayGoOn(c: int): bool = outputsOf(c).forall(e => not(takesFirst(e)))

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  action init = all {
    L::init,
    streams' = COMPS.mapBy(_ => { published: 0, numbering: 0, alive: false }),
    links' = INPUTS.mapBy(_ => FRESH),
  }

  action keepData = all { streams' = STREAMS, links' = LINKS }

  // Every step of `component_state`. Only the return of `stop` has a
  // condition from the data.
  action lifecycleStep = any {
    all {
      any {
        L::create, L::createAgain, L::autoStart, L::retryStart, L::beginDispose, L::releaseResource,
        L::creationReturns, L::creationCleanupReturns, L::creationCleanupFails, L::startReturns,
        L::ranWithoutFailure, L::fails, L::pauseReturns, L::stopFails, L::disposeFails, L::requestAdd,
      },
      keepData,
    },
    {
      nondet c = COMPS.oneOf()
      all { finished(c), L::stopReturnsOf(c), keepData }
    },
    // C2: the two steps that delete a node wait for the subscribers that
    // take: the end of a disposal for a removal, and the end of the erasure
    // of a node without an object.
    {
      nondet c = COMPS.oneOf()
      all { L::comp(c).reason == L::Removal implies removalMayGoOn(c), L::disposeReturnsOf(c), keepData }
    },
    {
      nondet c = COMPS.oneOf()
      all { removalMayGoOn(c), L::eraseCompletesOf(c), keepData }
    },
    all { ALLOWED.contains("start"),
      any { L::requestStart, L::requestStartAgain, L::requestStartDamaged, L::requestStartBlocked,
        L::requestStartUnbuilt }, keepData },
    all { ALLOWED.contains("stop"),
      any { L::requestStop, L::requestStopFailed, L::requestStopBlocked, L::requestStopUnbuilt,
        L::requestStopDamaged }, keepData },
    all { ALLOWED.contains("pause"), any { L::requestPause, L::requestWithdraw, L::requestResume }, keepData },
    all { ALLOWED.contains("restart"), L::requestRestart, keepData },
    all { ALLOWED.contains("replace"), L::requestReplace, keepData },
    all { ALLOWED.contains("remove"), L::requestRemove, keepData },
    all { ALLOWED.contains("retry"), any { L::requestCreateAgain, L::requestCleanupAgain }, keepData },
    all { ALLOWED.contains("shutdown"), L::requestShutdown, keepData },
  }

  action store(d: Data): bool = all { L::s' = L::s, streams' = d.streams, links' = d.links }

  action publish = {
    nondet c = SOURCES.oneOf()
    all {
      state(c) == L::Running,
      STREAMS.get(c).published < CHANGES,
      not(waits(LINKS, c)),
      store(published(STREAMS, LINKS, c)),
    }
  }

  // The subscriber of `e` has the effect of its next change. A relay
  // publishes its own change for it.
  def taken(e: (int, int), x: Link): Data = {
    val ls = LINKS.set(e, { ...x, view: x.view.union(Set(x.next)), next: x.next + 1, cut: false })
    if (RELAYS.contains(e._2)) published(STREAMS, ls, e._2) else { streams: STREAMS, links: ls }
  }

  action take = {
    nondet e = INPUTS.oneOf()
    val x = LINKS.get(e)
    all {
      mayTake(e._2),
      takeable(e),
      mayPublish(e._2),
      store(taken(e, { ...x, pipe: x.pipe.exclude(Set(x.next)) })),
    }
  }

  // F5: the producer replays the missing change.
  action replay = {
    nondet e = INPUTS.oneOf()
    all {
      RETURN.get(e) == "replay",
      state(e._2) == L::Running,
      state(e._1) == L::Running,
      not(LINKS.get(e).stale),
      hole(e),
      mayPublish(e._2),
      store(taken(e, { ...LINKS.get(e), replayed: true })),
    }
  }

  // The data after the subscriber's view of `e` was replaced by `x` (C1).
  def replaced(e: (int, int), x: Link): Data = {
    val ls = LINKS.set(e, x)
    val c = e._2
    if (not(RELAYS.contains(c))) { streams: STREAMS, links: ls }
    else if (STREAMS.get(c).published > 0) renumbered(STREAMS, ls, c)
    // Nothing was published in this numbering yet: it begins with what the
    // component now holds.
    else { streams: STREAMS.set(c, { ...STREAMS.get(c), published: contents(ls, c) }), links: ls }
  }

  // F5: the subscriber takes the producer's current contents.
  action takeStartingState = {
    nondet e = INPUTS.oneOf()
    all {
      RETURN.get(e) == "startingState",
      state(e._2) == L::Running,
      state(e._1) == L::Running,
      needsReturn(e),
      store(replaced(e, { ...LINKS.get(e), view: 1.to(STREAMS.get(e._1).published), reported: Set(),
        next: STREAMS.get(e._1).published + 1, pipe: Set(), stale: false, seeded: true, cut: false })),
    }
  }

  // F5 and F9: the subscriber is told of a reset. It begins again.
  action reportReset = {
    nondet e = INPUTS.oneOf()
    all {
      RETURN.get(e) != "startingState",
      state(e._2) == L::Running,
      LINKS.get(e).stale,
      store(replaced(e, { ...LINKS.get(e), view: Set(), reported: Set(), resets: LINKS.get(e).resets + 1, stale: false,
        cut: false })),
    }
  }

  // F5: the subscriber is told which changes it missed.
  action reportMissed = {
    nondet e = INPUTS.oneOf()
    val x = LINKS.get(e)
    val upTo = if (x.pipe == Set()) STREAMS.get(e._1).published + 1 else lowest(x.pipe)
    all {
      RETURN.get(e) == "changesOnly",
      state(e._2) == L::Running,
      not(x.stale),
      hole(e),
      store({ streams: STREAMS, links: LINKS.set(e, { ...x, reported: x.reported.union(x.next.to(upTo - 1)), next: upTo,
        cut: false }) }),
    }
  }

  // C4: the limit of a pipe ends while the pipe is full. The pipe cuts its
  // subscriber off.
  def canCutOff(e: (int, int)): bool = and {
    CUT_OFF.contains(e), LOSSLESS.contains(e), on(e), full(LINKS, e), not(LINKS.get(e).cut),
  }
  action cutOff = {
    nondet e = INPUTS.oneOf()
    all {
      canCutOff(e),
      store({ streams: STREAMS, links: LINKS.set(e, { ...LINKS.get(e), cut: true, wasCut: true }) }),
    }
  }

  action step = any { lifecycleStep, publish, take, replay, takeStartingState, reportReset, reportMissed, cutOff }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // F5: no change is lost unseen, whatever the components do.
  val everyChangeAccountedFor = INPUTS.forall(e => not(LINKS.get(e).stale) implies
    1.to(LINKS.get(e).next - 1).subseteq(LINKS.get(e).view.union(LINKS.get(e).reported)))

  val pipeHoldsOnlyWhatIsOwed = INPUTS.forall(e =>
    LINKS.get(e).pipe.subseteq(LINKS.get(e).next.to(STREAMS.get(e._1).published)))
  val pipeWithinCapacity = INPUTS.forall(e => LINKS.get(e).pipe.size() <= CAPACITY)
  val nothingTwice = INPUTS.forall(e => not(LINKS.get(e).stale) implies
    LINKS.get(e).view.intersect(LINKS.get(e).pipe) == Set())

  // A subscriber is told that it missed changes only on a connection that
  // follows changes only.
  val missedOnlyWhereDeclared = INPUTS.forall(e => RETURN.get(e) != "changesOnly" implies LINKS.get(e).reported == Set())

  // A relay's output is exactly what it holds: no input is applied twice and
  // none is left out.
  val relayPublishesWhatItTook = RELAYS.forall(c =>
    inputsOf(c).forall(e => not(LINKS.get(e).stale)) implies STREAMS.get(c).published == contents(LINKS, c))

  // Only a component with an object, or one that keeps its state, has a
  // stream of changes.
  val streamNeedsObject = COMPS.forall(c => STREAMS.get(c).published > 0 implies
    (L::comp(c).object or KEEPS_STATE.contains(c)))

  // C3: when a stop that drained has returned, a component that does not
  // publish has nothing left in a volatile pipe that it could have taken. A
  // component that publishes may leave what it could not pass on.
  val drainEndsWithNothingToTake = COMPS.forall(c =>
    (not(RELAYS.contains(c)) and L::s.before.get(c) == L::Stopping and (state(c) == L::Stopped or state(c) == L::Blocked))
      implies inputsOf(c).forall(e => DURABLE.contains(e) or not(takeable(e))))

  // C2: when a producer is deleted, no subscriber that takes had a change
  // of it that it could take. `links` holds the pipes as they were before
  // the step that deleted the producer.
  def justDeleted(c: int): bool = L::s.before.get(c) != L::NotInGraph and not(inGraph(c))
  val removalLetsTakersGoFirst = INPUTS.forall(e => justDeleted(e._1) implies not(and {
    mayTake(e._2),
    not(links.get(e).stale),
    links.get(e).pipe.contains(links.get(e).next),
    mayPublish(e._2),
  }))

  // T5 of `graph_topology`: when every connection catches up by a replay,
  // every component keeps its state and no component is removed, no
  // subscriber begins again and none is told that it missed a change.
  val fullCatchUpNeverBeginsAgain =
    (INPUTS.forall(e => RETURN.get(e) == "replay") and KEEPS_STATE == COMPS and not(ALLOWED.contains("remove")))
      implies INPUTS.forall(e => and {
        LINKS.get(e).resets == 0,
        not(LINKS.get(e).stale),
        LINKS.get(e).reported == Set(),
        STREAMS.get(e._2).numbering == 0,
      })

  // C4: only a full pipe that states a limit cuts its subscriber off.
  val cutOffOnlyAFullStatedPipe = INPUTS.forall(e => and {
    (LINKS.get(e).cut or LINKS.get(e).wasCut) implies (CUT_OFF.contains(e) and LOSSLESS.contains(e)),
    LINKS.get(e).cut implies full(LINKS, e),
  })

  // A Running component is held: it has a change to publish or to take, and
  // a full pipe keeps it from doing so.
  def held(c: int): bool = and {
    state(c) == L::Running,
    waits(LINKS, c),
    (SOURCES.contains(c) and STREAMS.get(c).published < CHANGES) or inputsOf(c).exists(e => takeable(e)),
  }
  // Running components have work: a source has a change to publish, or a
  // subscriber has a change to take or must be made whole.
  val workWaits: bool = or {
    SOURCES.exists(c => state(c) == L::Running and STREAMS.get(c).published < CHANGES),
    INPUTS.exists(e => state(e._1) == L::Running and state(e._2) == L::Running and (takeable(e) or needsReturn(e))),
  }
  // A data step can be taken.
  val dataCanMove: bool = or {
    INPUTS.exists(e => canCutOff(e)),
    SOURCES.exists(c => state(c) == L::Running and STREAMS.get(c).published < CHANGES and not(waits(LINKS, c))),
    INPUTS.exists(e => mayTake(e._2) and takeable(e) and mayPublish(e._2)),
    INPUTS.exists(e => state(e._1) == L::Running and state(e._2) == L::Running and needsReturn(e)
      and (RETURN.get(e) == "replay" implies (LINKS.get(e).stale or mayPublish(e._2)))),
  }
  // C5: the connections that keep a Running component from publishing: the
  // pipe to a subscriber that is not started is full and makes it wait.
  def holding: Set[(int, int)] = INPUTS.filter(e => and {
    state(e._1) == L::Running,
    on(e), LOSSLESS.contains(e), full(LINKS, e), not(LINKS.get(e).cut), not(L::ACTIVE.contains(state(e._2))),
  })
  def cannotPublish(c: int): bool = outputsOf(c).exists(e => holding.contains(e))
  // C6: nothing needs fixing: no component has a problem that needs a
  // person or a change from outside, and no Running component is held.
  def nothingToFix: bool = L::needsFixing == Set() and not(COMPS.exists(c => cannotPublish(c)))

  // C6: what `component_state` answers about what needs fixing holds with
  // data on every connection.
  val everyWaitIsExplained = L::everyWaitIsExplained
  val fixIsAValidRequest = L::fixIsAValidRequest
  def atRest: bool = not(L::changing) and not(L::s.shutdown)
  // C6: the list of what needs fixing matches the states of the
  // components, and a component that is started has no cause, as in
  // `component_state`.
  val needsFixingMatchesTheStates = L::needsFixingMatchesTheStates
  val startedHasNoCause = L::startedHasNoCause
  // C6: a component that cannot publish is held by a subscriber that is in
  // the graph and does not run, and that subscriber's wait has a cause.
  val heldProducerIsExplained = atRest implies holding.forall(e => and {
    inGraph(e._2),
    state(e._2) != L::Running,
    L::causesOf(e._2) != Set(),
  })

  // When the graph is Settled and nothing needs fixing, work that waits can
  // go on: the data is not stuck behind something that the list does not
  // show.
  val nothingToFixMeansDataCanMove =
    (L::graphStatus == L::Settled and nothingToFix and not(L::s.shutdown) and workWaits) implies dataCanMove

  // The end-to-end rule. When every component of the graph is Running and
  // no step of the data is possible, the data is complete: every source has
  // published all its changes, no pipe holds a change, and every subscriber
  // has taken each change of its producer or was told that it missed it.
  val runningAndStillMeansComplete =
    (COMPS.forall(c => state(c) == L::Running or not(inGraph(c))) and not(dataCanMove)) implies and {
      SOURCES.forall(c => inGraph(c) implies STREAMS.get(c).published == CHANGES),
      INPUTS.forall(e => (inGraph(e._1) and inGraph(e._2)) implies and {
        not(LINKS.get(e).stale),
        LINKS.get(e).pipe == Set(),
        LINKS.get(e).view.union(LINKS.get(e).reported) == 1.to(STREAMS.get(e._1).published),
      }),
    }

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  pure val LAST = COMPS.filter(c => outputsOf(c) == Set() and inputsOf(c) != Set())
  val witnessNoEndToEnd = not(and {
    COMPS.forall(c => state(c) == L::Running),
    LAST.forall(c => inputsOf(c).forall(e => LINKS.get(e).view == 1.to(CHANGES))),
    L::graphStatus == L::Settled,
    nothingToFix,
  })
  // A producer publishes before its subscriber has started for the first time.
  val witnessNoPublishedBeforeSubscriberStarted = not(INPUTS.exists(e => and {
    STREAMS.get(e._1).published > 0, not(L::ACTIVE.contains(state(e._2))), inGraph(e._2),
    LINKS.get(e).view == Set(), LINKS.get(e).reported == Set(), LINKS.get(e).pipe == Set(),
  }))
  val witnessNoReplay = not(INPUTS.exists(e => LINKS.get(e).replayed))
  val witnessNoStartingState = not(INPUTS.exists(e => LINKS.get(e).seeded))
  val witnessNoMissedChanges = not(INPUTS.exists(e => LINKS.get(e).reported != Set()))
  val witnessNoResetReported = not(INPUTS.exists(e => LINKS.get(e).resets > 0))
  val witnessNoStaleView = not(INPUTS.exists(e => LINKS.get(e).stale and inGraph(e._2)))
  val witnessNoDiscardedOnRemoval = not(INPUTS.exists(e => LINKS.get(e).discarded))
  // C2: the removal of a producer waits while a subscriber that takes still
  // has a change of it to take.
  val witnessNoRemovalWaitsForSubscriberThatTakes = not(COMPS.exists(c => and {
    state(c) == L::Disposing, L::comp(c).reason == L::Removal, L::comp(c).object, not(removalMayGoOn(c)),
  }))
  // C2: a producer was deleted, and its subscriber took every change of it
  // first.
  val witnessNoProducerRemovedAfterItsSubscriberTook = not(INPUTS.exists(e => and {
    justDeleted(e._1), inGraph(e._2), streams.get(e._1).published == CHANGES, links.get(e).view == 1.to(CHANGES),
    links.get(e).pipe == Set(),
  }))
  // C2: a producer was deleted, and what its subscriber, which does not
  // take, had not taken is thrown away.
  val witnessNoDiscardedForSubscriberThatDoesNotTake = not(INPUTS.exists(e => and {
    justDeleted(e._1), inGraph(e._2), links.get(e).pipe != Set(), not(mayTake(e._2)),
  }))
  // T5 of `graph_topology`: a relay that catches up by a starting state was
  // stopped and started, and the component after it is told to begin again.
  val witnessNoBeginAgainAfterAStartingState = not(INPUTS.exists(e => and {
    RETURN.get(e) == "replay", LINKS.get(e).resets > 0,
    INPUTS.exists(f => f._2 == e._1 and LINKS.get(f).seeded),
    L::s.faults == 0, COMPS.forall(c => inGraph(c)),
  }))
  val witnessNoCaughtUpAfterFailure = not(INPUTS.exists(e => and {
    L::s.faults > 0, state(e._2) == L::Running, LINKS.get(e).replayed, LINKS.get(e).view == 1.to(CHANGES),
  }))
  val witnessNoProducerHeldByPausedSubscriber =
    not(COMPS.exists(c => held(c) and outputsOf(c).exists(e => state(e._2) == L::Quiesced and full(LINKS, e))))
  // C3: a component that publishes has stopped while its subscriber was
  // paused, and a change that it could not pass on is left in its pipe.
  val witnessNoStoppedWithInputLeft = not(RELAYS.exists(c => and {
    L::s.before.get(c) == L::Stopping, state(c) == L::Stopped,
    inputsOf(c).exists(e => not(DURABLE.contains(e)) and takeable(e)),
    outputsOf(c).exists(e => L::s.before.get(e._2) == L::Quiesced and full(LINKS, e)),
  }))
  // C5: the graph is Settled, no component has a problem to fix, and a
  // Running component cannot publish.
  val witnessNoHeldByFullPipe =
    not(L::graphStatus == L::Settled and L::needsFixing == Set() and holding != Set())
  // One branch has every change while the component of another branch of
  // the same producer does not run.
  val witnessNoBranchCompleteBesideOneThatDoesNotRun = not(INPUTS.exists(e => and {
    state(e._2) == L::Running, LINKS.get(e).view == 1.to(CHANGES),
    INPUTS.exists(o => o._1 == e._1 and o._2 != e._2 and inGraph(o._2) and not(L::ACTIVE.contains(state(o._2)))),
  }))
  // C6: a Running component cannot publish, and the cause that the graph
  // names is a subscriber that is not to run. A start request fixes it.
  val witnessNoHeldByComponentNotToRun = not(atRest and holding.exists(e =>
    L::causesOf(e._2).exists(k => k.root == e._2 and k.problem == L::NotToRun) and L::validStart(e._2)))
  // T5 of `graph_topology`: a component was stopped and started again, and
  // the last component has every change, by a replay.
  val witnessNoWholeAgainAfterStopAndStart = not(and {
    L::s.requests == 2,
    COMPS.forall(c => state(c) == L::Running),
    LAST.forall(c => inputsOf(c).forall(e => LINKS.get(e).view == 1.to(CHANGES))),
    INPUTS.exists(e => LINKS.get(e).replayed),
  })
  // C4: a subscriber that was cut off has every change again.
  val witnessNoCaughtUpAfterCutOff = not(INPUTS.exists(e => and {
    LINKS.get(e).wasCut, not(LINKS.get(e).cut), state(e._2) == L::Running, LINKS.get(e).view == 1.to(CHANGES),
  }))
  // C4: while one subscriber is paused and cut off, another subscriber of
  // the same producer has every change.
  val witnessNoOtherSubscriberServedAfterCutOff = not(INPUTS.exists(e => and {
    LINKS.get(e).cut, state(e._2) == L::Quiesced,
    INPUTS.exists(f => f._1 == e._1 and f != e and LINKS.get(f).view == 1.to(CHANGES)),
  }))
  // C1: a relay that keeps its state begins a new numbering.
  val witnessNoRebuildCascade =
    not(RELAYS.exists(c => KEEPS_STATE.contains(c) and inGraph(c) and STREAMS.get(c).numbering > 0))
  // A component that does not keep its state is made whole again after its
  // object was replaced.
  val witnessNoRebuiltAfterOwnReplacement = not(INPUTS.exists(e => and {
    not(KEEPS_STATE.contains(e._2)), LINKS.get(e).seeded, STREAMS.get(e._2).numbering > 0, state(e._2) == L::Running,
    not(LINKS.get(e).stale),
  }))
  val witnessNoDrainedThenBlocked = not(COMPS.exists(c => and {
    L::s.before.get(c) == L::Stopping, state(c) == L::Blocked,
    inputsOf(c).exists(e => LINKS.get(e).view != Set()),
  }))
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// A source and a reaction on a lossless volatile pipe, with a replay. Two
// requests of any kind but a shutdown, and one failure.
// check: changing_graph_pair invariant everyChangeAccountedFor holds
// check: changing_graph_pair invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_pair invariant pipeWithinCapacity holds
// check: changing_graph_pair invariant nothingTwice holds
// check: changing_graph_pair invariant missedOnlyWhereDeclared holds
// check: changing_graph_pair invariant relayPublishesWhatItTook holds
// check: changing_graph_pair invariant streamNeedsObject holds
// check: changing_graph_pair invariant drainEndsWithNothingToTake holds
// check: changing_graph_pair invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_pair invariant everyWaitIsExplained holds
// check: changing_graph_pair invariant fixIsAValidRequest holds
// check: changing_graph_pair invariant needsFixingMatchesTheStates holds
// check: changing_graph_pair invariant startedHasNoCause holds
// check: changing_graph_pair invariant heldProducerIsExplained holds
// check: changing_graph_pair invariant runningAndStillMeansComplete holds
// check: changing_graph_pair invariant removalLetsTakersGoFirst holds
// check: changing_graph_pair invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_pair invariant witnessNoPublishedBeforeSubscriberStarted violated -- witness: the source starts first and publishes before its subscriber has started; the replay makes the subscriber whole
// check: changing_graph_pair invariant witnessNoReplay violated -- witness
// check: changing_graph_pair invariant witnessNoProducerHeldByPausedSubscriber violated -- witness
// check: changing_graph_pair invariant witnessNoDiscardedOnRemoval violated -- witness
// check: changing_graph_pair invariant witnessNoRemovalWaitsForSubscriberThatTakes violated -- witness: the source is removed while the reaction still has a change of it to take, and the removal waits
// check: changing_graph_pair invariant witnessNoProducerRemovedAfterItsSubscriberTook violated -- witness: the source is deleted after the reaction took every change of it
// check: changing_graph_pair invariant witnessNoDiscardedForSubscriberThatDoesNotTake violated -- witness: the source is deleted while the reaction does not take, and what the reaction had not taken is thrown away
// check: changing_graph_pair invariant witnessNoCaughtUpAfterFailure violated -- witness
// check: changing_graph_pair invariant witnessNoResetReported violated -- witness
// check: changing_graph_pair invariant witnessNoDrainedThenBlocked violated -- witness
module changing_graph_pair {
  import changing_graph(
    N = 2,
    INPUTS = Set((0, 1)),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 1,
    ALLOWED = Set("start", "stop", "pause", "restart", "replace", "remove"),
    LOSSLESS = Set((0, 1)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay"),
    KEEPS_STATE = Set(0, 1),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// A source, a relay and a reaction in a chain on lossless volatile pipes.
// Two requests: stops and pauses.
// check: changing_graph_chain invariant everyChangeAccountedFor holds
// check: changing_graph_chain invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_chain invariant pipeWithinCapacity holds
// check: changing_graph_chain invariant nothingTwice holds
// check: changing_graph_chain invariant missedOnlyWhereDeclared holds
// check: changing_graph_chain invariant relayPublishesWhatItTook holds
// check: changing_graph_chain invariant streamNeedsObject holds
// check: changing_graph_chain invariant drainEndsWithNothingToTake holds
// check: changing_graph_chain invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_chain invariant everyWaitIsExplained holds
// check: changing_graph_chain invariant fixIsAValidRequest holds
// check: changing_graph_chain invariant needsFixingMatchesTheStates holds
// check: changing_graph_chain invariant startedHasNoCause holds
// check: changing_graph_chain invariant heldProducerIsExplained holds
// check: changing_graph_chain invariant runningAndStillMeansComplete holds
// check: changing_graph_chain invariant fullCatchUpNeverBeginsAgain holds
// check: changing_graph_chain invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_chain invariant witnessNoStoppedWithInputLeft violated -- witness: a paused reaction does not hold the stop of the relay before it: the relay stops, and the change that it could not pass on stays in its pipe
// check: changing_graph_chain invariant witnessNoDrainedThenBlocked violated -- witness
module changing_graph_chain {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("stop", "pause"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// A source and a reaction on a durable lossless pipe. The reaction is not
// started by the graph; one start request.
// check: changing_graph_durable invariant everyChangeAccountedFor holds
// check: changing_graph_durable invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_durable invariant pipeWithinCapacity holds
// check: changing_graph_durable invariant nothingTwice holds
// check: changing_graph_durable invariant missedOnlyWhereDeclared holds
// check: changing_graph_durable invariant relayPublishesWhatItTook holds
// check: changing_graph_durable invariant streamNeedsObject holds
// check: changing_graph_durable invariant drainEndsWithNothingToTake holds
// check: changing_graph_durable invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_durable invariant everyWaitIsExplained holds
// check: changing_graph_durable invariant fixIsAValidRequest holds
// check: changing_graph_durable invariant needsFixingMatchesTheStates holds
// check: changing_graph_durable invariant startedHasNoCause holds
// check: changing_graph_durable invariant heldProducerIsExplained holds
// check: changing_graph_durable invariant witnessNoHeldByFullPipe violated -- witness: a Running source cannot publish, because the durable pipe to a reaction that is not started is full; the graph is Settled, and what needs fixing shows the source
// check: changing_graph_durable invariant witnessNoHeldByComponentNotToRun violated -- witness: the source cannot publish because the reaction is not to run; the graph names the reaction, and a start request for it is valid
// check: changing_graph_durable invariant runningAndStillMeansComplete holds
// check: changing_graph_durable invariant fullCatchUpNeverBeginsAgain holds
// check: changing_graph_durable invariant witnessNoEndToEnd violated -- witness
module changing_graph_durable {
  import changing_graph(
    N = 2,
    INPUTS = Set((0, 1)),
    AUTO_START = Set(0),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 1,
    MAX_FAULTS = 0,
    ALLOWED = Set("start"),
    LOSSLESS = Set((0, 1)),
    DURABLE = Set((0, 1)),
    RETURN = Map((0, 1) -> "replay"),
    KEEPS_STATE = Set(0, 1),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// A chain whose source has a volatile output identity, and whose subscribers
// take a starting state. One replacement.
// check: changing_graph_rebuild invariant everyChangeAccountedFor holds
// check: changing_graph_rebuild invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_rebuild invariant pipeWithinCapacity holds
// check: changing_graph_rebuild invariant nothingTwice holds
// check: changing_graph_rebuild invariant missedOnlyWhereDeclared holds
// check: changing_graph_rebuild invariant relayPublishesWhatItTook holds
// check: changing_graph_rebuild invariant streamNeedsObject holds
// check: changing_graph_rebuild invariant drainEndsWithNothingToTake holds
// check: changing_graph_rebuild invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_rebuild invariant everyWaitIsExplained holds
// check: changing_graph_rebuild invariant fixIsAValidRequest holds
// check: changing_graph_rebuild invariant needsFixingMatchesTheStates holds
// check: changing_graph_rebuild invariant startedHasNoCause holds
// check: changing_graph_rebuild invariant heldProducerIsExplained holds
// check: changing_graph_rebuild invariant runningAndStillMeansComplete holds
// check: changing_graph_rebuild invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_rebuild invariant witnessNoStaleView violated -- witness
// check: changing_graph_rebuild invariant witnessNoStartingState violated -- witness
// check: changing_graph_rebuild invariant witnessNoRebuildCascade violated -- witness: a relay that takes a new starting state begins a new numbering, and its own subscriber is made whole in turn
module changing_graph_rebuild {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 1,
    MAX_FAULTS = 0,
    ALLOWED = Set("replace"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "startingState", (1, 2) -> "startingState"),
    KEEPS_STATE = Set(1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// A source and a reaction that follows changes only, with no request: the
// graph only starts them.
// check: changing_graph_late_start invariant everyChangeAccountedFor holds
// check: changing_graph_late_start invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_late_start invariant pipeWithinCapacity holds
// check: changing_graph_late_start invariant nothingTwice holds
// check: changing_graph_late_start invariant missedOnlyWhereDeclared holds
// check: changing_graph_late_start invariant relayPublishesWhatItTook holds
// check: changing_graph_late_start invariant streamNeedsObject holds
// check: changing_graph_late_start invariant drainEndsWithNothingToTake holds
// check: changing_graph_late_start invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_late_start invariant everyWaitIsExplained holds
// check: changing_graph_late_start invariant fixIsAValidRequest holds
// check: changing_graph_late_start invariant needsFixingMatchesTheStates holds
// check: changing_graph_late_start invariant startedHasNoCause holds
// check: changing_graph_late_start invariant heldProducerIsExplained holds
// check: changing_graph_late_start invariant runningAndStillMeansComplete holds
// check: changing_graph_late_start invariant witnessNoPublishedBeforeSubscriberStarted violated -- witness
// check: changing_graph_late_start invariant witnessNoMissedChanges violated -- witness: the source starts first and publishes before its subscriber has started; a subscriber that follows changes only misses those changes. DrasiLib prevents this today with `waitForSubscribers`
// check: changing_graph_late_start invariant witnessNoEndToEnd violated -- witness
module changing_graph_late_start {
  import changing_graph(
    N = 2,
    INPUTS = Set((0, 1)),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 0,
    MAX_FAULTS = 0,
    ALLOWED = Set(),
    LOSSLESS = Set((0, 1)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "changesOnly"),
    KEEPS_STATE = Set(0, 1),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// The chain again, with two requests of any kind but a shutdown.
// check: changing_graph_chain_requests invariant everyChangeAccountedFor holds
// check: changing_graph_chain_requests invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_chain_requests invariant pipeWithinCapacity holds
// check: changing_graph_chain_requests invariant nothingTwice holds
// check: changing_graph_chain_requests invariant missedOnlyWhereDeclared holds
// check: changing_graph_chain_requests invariant relayPublishesWhatItTook holds
// check: changing_graph_chain_requests invariant streamNeedsObject holds
// check: changing_graph_chain_requests invariant drainEndsWithNothingToTake holds
// check: changing_graph_chain_requests invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_chain_requests invariant everyWaitIsExplained holds
// check: changing_graph_chain_requests invariant fixIsAValidRequest holds
// check: changing_graph_chain_requests invariant needsFixingMatchesTheStates holds
// check: changing_graph_chain_requests invariant startedHasNoCause holds
// check: changing_graph_chain_requests invariant heldProducerIsExplained holds
// check: changing_graph_chain_requests invariant runningAndStillMeansComplete holds
// check: changing_graph_chain_requests invariant removalLetsTakersGoFirst holds
// check: changing_graph_chain_requests invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_chain_requests invariant witnessNoDiscardedOnRemoval violated -- witness
// check: changing_graph_chain_requests invariant witnessNoResetReported violated -- witness
// check: changing_graph_chain_requests invariant witnessNoRebuildCascade violated -- witness
module changing_graph_chain_requests {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("start", "stop", "pause", "restart", "replace", "remove"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// The chain again, with one request of any kind but a shutdown and one
// failure.
// check: changing_graph_chain_failure invariant everyChangeAccountedFor holds
// check: changing_graph_chain_failure invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_chain_failure invariant pipeWithinCapacity holds
// check: changing_graph_chain_failure invariant nothingTwice holds
// check: changing_graph_chain_failure invariant missedOnlyWhereDeclared holds
// check: changing_graph_chain_failure invariant relayPublishesWhatItTook holds
// check: changing_graph_chain_failure invariant streamNeedsObject holds
// check: changing_graph_chain_failure invariant drainEndsWithNothingToTake holds
// check: changing_graph_chain_failure invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_chain_failure invariant everyWaitIsExplained holds
// check: changing_graph_chain_failure invariant fixIsAValidRequest holds
// check: changing_graph_chain_failure invariant needsFixingMatchesTheStates holds
// check: changing_graph_chain_failure invariant startedHasNoCause holds
// check: changing_graph_chain_failure invariant heldProducerIsExplained holds
// check: changing_graph_chain_failure invariant runningAndStillMeansComplete holds
// check: changing_graph_chain_failure invariant removalLetsTakersGoFirst holds
// check: changing_graph_chain_failure invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_chain_failure invariant witnessNoCaughtUpAfterFailure violated -- witness
module changing_graph_chain_failure {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 1,
    MAX_FAULTS = 1,
    ALLOWED = Set("start", "stop", "pause", "restart", "replace", "remove"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// One source with two reactions: one on a lossless pipe with a replay, one
// on a lossy pipe with a starting state.
// check: changing_graph_fan_out invariant everyChangeAccountedFor holds
// check: changing_graph_fan_out invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_fan_out invariant pipeWithinCapacity holds
// check: changing_graph_fan_out invariant nothingTwice holds
// check: changing_graph_fan_out invariant missedOnlyWhereDeclared holds
// check: changing_graph_fan_out invariant relayPublishesWhatItTook holds
// check: changing_graph_fan_out invariant streamNeedsObject holds
// check: changing_graph_fan_out invariant drainEndsWithNothingToTake holds
// check: changing_graph_fan_out invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_fan_out invariant everyWaitIsExplained holds
// check: changing_graph_fan_out invariant fixIsAValidRequest holds
// check: changing_graph_fan_out invariant needsFixingMatchesTheStates holds
// check: changing_graph_fan_out invariant startedHasNoCause holds
// check: changing_graph_fan_out invariant heldProducerIsExplained holds
// check: changing_graph_fan_out invariant runningAndStillMeansComplete holds
// check: changing_graph_fan_out invariant removalLetsTakersGoFirst holds
// check: changing_graph_fan_out invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_fan_out invariant witnessNoProducerHeldByPausedSubscriber violated -- witness
// check: changing_graph_fan_out invariant witnessNoStartingState violated -- witness
// check: changing_graph_fan_out invariant witnessNoBranchCompleteBesideOneThatDoesNotRun violated -- witness: one reaction has every change of the source while the other reaction does not run
module changing_graph_fan_out {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (0, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("start", "stop", "pause", "restart", "replace", "remove"),
    LOSSLESS = Set((0, 1)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay", (0, 2) -> "startingState"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// Two sources into one reaction.
// check: changing_graph_fan_in invariant everyChangeAccountedFor holds
// check: changing_graph_fan_in invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_fan_in invariant pipeWithinCapacity holds
// check: changing_graph_fan_in invariant nothingTwice holds
// check: changing_graph_fan_in invariant missedOnlyWhereDeclared holds
// check: changing_graph_fan_in invariant relayPublishesWhatItTook holds
// check: changing_graph_fan_in invariant streamNeedsObject holds
// check: changing_graph_fan_in invariant drainEndsWithNothingToTake holds
// check: changing_graph_fan_in invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_fan_in invariant everyWaitIsExplained holds
// check: changing_graph_fan_in invariant fixIsAValidRequest holds
// check: changing_graph_fan_in invariant needsFixingMatchesTheStates holds
// check: changing_graph_fan_in invariant startedHasNoCause holds
// check: changing_graph_fan_in invariant heldProducerIsExplained holds
// check: changing_graph_fan_in invariant runningAndStillMeansComplete holds
// check: changing_graph_fan_in invariant removalLetsTakersGoFirst holds
// check: changing_graph_fan_in invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_fan_in invariant witnessNoDrainedThenBlocked violated -- witness
module changing_graph_fan_in {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 2), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("start", "stop", "pause", "restart", "replace", "remove"),
    LOSSLESS = Set((0, 2), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 2) -> "replay", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 1
  ).*
}

// A chain whose relay does not keep its state, with a starting state on both
// connections. One replacement or start request and one failure.
// check: changing_graph_volatile_state invariant everyChangeAccountedFor holds
// check: changing_graph_volatile_state invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_volatile_state invariant pipeWithinCapacity holds
// check: changing_graph_volatile_state invariant nothingTwice holds
// check: changing_graph_volatile_state invariant missedOnlyWhereDeclared holds
// check: changing_graph_volatile_state invariant relayPublishesWhatItTook holds
// check: changing_graph_volatile_state invariant streamNeedsObject holds
// check: changing_graph_volatile_state invariant drainEndsWithNothingToTake holds
// check: changing_graph_volatile_state invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_volatile_state invariant everyWaitIsExplained holds
// check: changing_graph_volatile_state invariant fixIsAValidRequest holds
// check: changing_graph_volatile_state invariant needsFixingMatchesTheStates holds
// check: changing_graph_volatile_state invariant startedHasNoCause holds
// check: changing_graph_volatile_state invariant heldProducerIsExplained holds
// check: changing_graph_volatile_state invariant runningAndStillMeansComplete holds
// check: changing_graph_volatile_state invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_volatile_state invariant witnessNoRebuiltAfterOwnReplacement violated -- witness: a relay that lost its state with its object takes a new starting state, and its subscriber is made whole after it
module changing_graph_volatile_state {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 1,
    MAX_FAULTS = 1,
    ALLOWED = Set("start", "replace"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "startingState", (1, 2) -> "startingState"),
    KEEPS_STATE = Set(0, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// A chain whose last pipe is durable. The reaction is not started by the
// graph; one start request.
// check: changing_graph_durable_chain invariant everyChangeAccountedFor holds
// check: changing_graph_durable_chain invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_durable_chain invariant pipeWithinCapacity holds
// check: changing_graph_durable_chain invariant nothingTwice holds
// check: changing_graph_durable_chain invariant missedOnlyWhereDeclared holds
// check: changing_graph_durable_chain invariant relayPublishesWhatItTook holds
// check: changing_graph_durable_chain invariant streamNeedsObject holds
// check: changing_graph_durable_chain invariant drainEndsWithNothingToTake holds
// check: changing_graph_durable_chain invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_durable_chain invariant everyWaitIsExplained holds
// check: changing_graph_durable_chain invariant fixIsAValidRequest holds
// check: changing_graph_durable_chain invariant needsFixingMatchesTheStates holds
// check: changing_graph_durable_chain invariant startedHasNoCause holds
// check: changing_graph_durable_chain invariant heldProducerIsExplained holds
// check: changing_graph_durable_chain invariant runningAndStillMeansComplete holds
// check: changing_graph_durable_chain invariant fullCatchUpNeverBeginsAgain holds
// check: changing_graph_durable_chain invariant witnessNoHeldByFullPipe violated -- witness: the relay cannot publish to a reaction that is not started, the source waits behind it, and what needs fixing shows the relay
// check: changing_graph_durable_chain invariant witnessNoEndToEnd violated -- witness
module changing_graph_durable_chain {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 1,
    MAX_FAULTS = 0,
    ALLOWED = Set("start"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set((1, 2)),
    RETURN = Map((0, 1) -> "replay", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// One source with two reactions on lossless pipes. The pipe to the first
// reaction states a limit. Two requests: pauses and stops.
// check: changing_graph_cut_off invariant everyChangeAccountedFor holds
// check: changing_graph_cut_off invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_cut_off invariant pipeWithinCapacity holds
// check: changing_graph_cut_off invariant nothingTwice holds
// check: changing_graph_cut_off invariant missedOnlyWhereDeclared holds
// check: changing_graph_cut_off invariant relayPublishesWhatItTook holds
// check: changing_graph_cut_off invariant streamNeedsObject holds
// check: changing_graph_cut_off invariant drainEndsWithNothingToTake holds
// check: changing_graph_cut_off invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_cut_off invariant everyWaitIsExplained holds
// check: changing_graph_cut_off invariant fixIsAValidRequest holds
// check: changing_graph_cut_off invariant needsFixingMatchesTheStates holds
// check: changing_graph_cut_off invariant startedHasNoCause holds
// check: changing_graph_cut_off invariant heldProducerIsExplained holds
// check: changing_graph_cut_off invariant runningAndStillMeansComplete holds
// check: changing_graph_cut_off invariant fullCatchUpNeverBeginsAgain holds
// check: changing_graph_cut_off invariant cutOffOnlyAFullStatedPipe holds
// check: changing_graph_cut_off invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_cut_off invariant witnessNoOtherSubscriberServedAfterCutOff violated -- witness: a paused subscriber that its pipe has cut off no longer keeps the producer from the subscriber that runs
// check: changing_graph_cut_off invariant witnessNoCaughtUpAfterCutOff violated -- witness: a subscriber that was cut off catches up by a replay and has every change
module changing_graph_cut_off {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (0, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("pause", "stop"),
    LOSSLESS = Set((0, 1), (0, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay", (0, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set((0, 1)),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// The chain, where every connection catches up by a replay. Two requests: a
// stop and a start.
// check: changing_graph_stop_start invariant everyChangeAccountedFor holds
// check: changing_graph_stop_start invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_stop_start invariant pipeWithinCapacity holds
// check: changing_graph_stop_start invariant nothingTwice holds
// check: changing_graph_stop_start invariant missedOnlyWhereDeclared holds
// check: changing_graph_stop_start invariant relayPublishesWhatItTook holds
// check: changing_graph_stop_start invariant streamNeedsObject holds
// check: changing_graph_stop_start invariant drainEndsWithNothingToTake holds
// check: changing_graph_stop_start invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_stop_start invariant everyWaitIsExplained holds
// check: changing_graph_stop_start invariant fixIsAValidRequest holds
// check: changing_graph_stop_start invariant needsFixingMatchesTheStates holds
// check: changing_graph_stop_start invariant startedHasNoCause holds
// check: changing_graph_stop_start invariant heldProducerIsExplained holds
// check: changing_graph_stop_start invariant runningAndStillMeansComplete holds
// check: changing_graph_stop_start invariant fullCatchUpNeverBeginsAgain holds
// check: changing_graph_stop_start invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_stop_start invariant witnessNoWholeAgainAfterStopAndStart violated -- witness: a component is stopped and started again, it catches up by a replay, and the reaction has every change without beginning again
module changing_graph_stop_start {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("stop", "start"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "replay", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}

// The same chain, where the relay catches up from the source by a starting
// state. `graph_topology` (T5) makes a reaction that must deliver each change
// once wait after such a connection: this instance shows why.
// check: changing_graph_skip invariant everyChangeAccountedFor holds
// check: changing_graph_skip invariant pipeHoldsOnlyWhatIsOwed holds
// check: changing_graph_skip invariant pipeWithinCapacity holds
// check: changing_graph_skip invariant nothingTwice holds
// check: changing_graph_skip invariant missedOnlyWhereDeclared holds
// check: changing_graph_skip invariant relayPublishesWhatItTook holds
// check: changing_graph_skip invariant streamNeedsObject holds
// check: changing_graph_skip invariant drainEndsWithNothingToTake holds
// check: changing_graph_skip invariant nothingToFixMeansDataCanMove holds
// check: changing_graph_skip invariant everyWaitIsExplained holds
// check: changing_graph_skip invariant fixIsAValidRequest holds
// check: changing_graph_skip invariant needsFixingMatchesTheStates holds
// check: changing_graph_skip invariant startedHasNoCause holds
// check: changing_graph_skip invariant heldProducerIsExplained holds
// check: changing_graph_skip invariant runningAndStillMeansComplete holds
// check: changing_graph_skip invariant witnessNoEndToEnd violated -- witness
// check: changing_graph_skip invariant witnessNoStartingState violated -- witness
// check: changing_graph_skip invariant witnessNoBeginAgainAfterAStartingState violated -- witness: the relay is stopped and started, takes a starting state and begins a new numbering, and the reaction after it is told to begin again
module changing_graph_skip {
  import changing_graph(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 0,
    ALLOWED = Set("stop", "start"),
    LOSSLESS = Set((0, 1), (1, 2)),
    DURABLE = Set(),
    RETURN = Map((0, 1) -> "startingState", (1, 2) -> "replay"),
    KEEPS_STATE = Set(0, 1, 2),
    CUT_OFF = Set(),
    CAPACITY = 1,
    CHANGES = 2
  ).*
}
