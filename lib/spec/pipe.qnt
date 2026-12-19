// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// What this model covers
//
// The data path between one producer and the subscribers of its output
// port, each on its own edge with its own bounded FIFO pipe:
//
// - The pipe contracts: a send accepted with a receipt is in the pipe; a
//   failure whose acceptance is NotAccepted is not; Unknown may be either.
//   Backpressure at capacity, FIFO order in the producer's sequence, receive
//   returning None only when the pipe is closed and drained, close (rejects
//   new sends, drains what it accepted) versus cancel (may discard), and
//   close and cancel waking a blocked send or receive.
// - Fan-out: the producer sends each output on every edge in turn, and
//   confirms it (ContinuousModel::delivery_completed) only after every
//   branch accepted it, or skipped it because the edge is switched off.
// - Stops: a subscriber stops on its own, and the whole graph stops for
//   shutdown, while the producer may be blocked on a full pipe and a
//   reaction may be stuck handing an input to an observer that stopped
//   reading. The stop drains the producer first, then each subscriber that
//   is still processing. The producer is either first in the stop, or a
//   continuous model whose own input comes from another member of the stop,
//   which the stop pauses only once that input has drained.
//
// DrasiLib symbols and files it describes
//
// - lib/src/graph/pipe.rs: EnqueueReceipt, SendFailure::acceptance,
//   AcceptanceState (NotAccepted, Unknown), EnvelopeSender::send,
//   EnvelopeReceiver::receive, Delivery, Pipe.
// - lib/src/graph/pipe/bounded.rs: PipeControl (close, cancel, is_idle),
//   BoundedPipe and BoundedPipeConfig, its Sender::send_message,
//   Receiver::receive and Receiver's Drop, Closure (Open, Draining,
//   Cancelled).
// - lib/src/graph/engine/emissions.rs: forward_emissions (one branch at a
//   time, a switched-off edge skips, a failed branch fails the producer).
// - lib/src/graph/engine/processing.rs: run_node (a send raced with
//   sends_released, then delivery_completed; the quiesce check).
// - lib/src/graph/engine/flow.rs: sends_released, FlowProgress::drained,
//   DeliveryWork (a delivery is in flight until its handling ends).
// - lib/src/graph/engine/controller/drain.rs: begin_drain,
//   pause_for_drain, release_blocked_sends, advance_drains (a stopped or
//   stalled subscriber is not waited for).
// - lib/src/graph/engine/controller/completion.rs and stop.rs: an
//   exhausted producer closes its output pipes; a stopped subscriber's
//   edges are switched off (Graph::switch_subscriber).
// - lib/src/graph/engine/edge_delivery.rs: EdgeDelivery::admit (Skip),
//   EdgeDelivery::off and interrupted.
// - lib/src/graph/engine/reaction_batching.rs: ReactionBatchState keeps a
//   reaction's unconfirmed inputs; interruptible_call and
//   Flushed::Interrupted.
// - lib/src/graph/component/contract.rs: ContinuousModel::delivery_completed,
//   Reaction::observer_delivery, ObserverDelivery (release_observers,
//   stalled).
//
// What it abstracts away
//
// - An envelope is its sequence on the producer's one output stream,
//   1..MESSAGES. Payloads, schemas, execution contexts, metrics and byte
//   budgets (ByteBoundedPipeConfig) are omitted. send_batch is a series of
//   sends without atomicity, so it is not modelled separately.
// - The producer is an abstract source or continuous model: each step
//   takes its next output (Source::next or a transform's result). Its
//   input side is reduced to when the stop may pause it (between outputs,
//   with PRODUCER_HAS_UPSTREAM); handling tickets
//   (FlowProgress::confirm_on_handling), the replay of unconfirmed output
//   after a restart and re-reads for skipped outputs are outside this model:
//   a skipped or abandoned output is only recorded.
// - A subscriber is an abstract continuous model or reaction with one
//   input: handling an input is one step, after which it confirms its
//   input progress. With OBSERVER_STALLS it is a reaction with observer-only
//   deliveries whose handling waits while its observer is not reading.
// - Dropping every sender ends the stream like close (receive drains and
//   then returns None); dropping the receiver cancels the pipe
//   (Receiver's Drop), so cancel covers it.
// - Each step is atomic. The bounded pipe makes acceptance and close
//   linearizable (Sender::send_message holds the closure's read guard).
// - Graph changes, held edges, retries of a failed handle, process
//   restarts and drain deadlines are omitted. A missed deadline shows as a
//   quiescent state in which a requested stop has not completed.
// - SWITCH_WHEN_PAUSED is a candidate fix that the code does not have.
//
// Bounds: one producer, BRANCHES edges and subscribers (1 or 2), MESSAGES
// outputs (2 or 3), CAPACITY per pipe (1 or 2), at most STOP_BUDGET
// individual subscriber stops and one shutdown; see the instances.

module pipe {
  // Number of the producer's edges, each to its own subscriber (fan-out).
  const BRANCHES: int
  // Outputs the producer emits before its output ends.
  const MESSAGES: int
  // Capacity of each bounded pipe (BoundedPipeConfig::capacity).
  const CAPACITY: int
  // The environment may close or cancel any pipe at any time
  // (PipeControl::close, PipeControl::cancel).
  const PIPE_CONTROL: bool
  // The pipe is an abstract EnvelopeSender whose acceptance can be
  // uncertain, as a durable commit's can (PipeError::AcceptanceUnknown),
  // instead of the bounded pipe, whose failures are all definite.
  const UNCERTAIN_ACCEPTANCE: bool
  // The environment may stop and start a subscriber, and stop the whole
  // graph for shutdown.
  const STOPS: bool
  // Individual subscriber stops the environment may request.
  const STOP_BUDGET: int
  // Subscribers are reactions with observer-only deliveries whose observer
  // may stop reading (Reaction::observer_delivery).
  const OBSERVER_STALLS: bool
  // A stopped subscriber's volatile edges are switched off: the producer
  // skips them and abandons a send blocked on them (b05c4cd5b and later).
  const EDGE_SWITCH: bool
  // A stop releases a quiescing producer's sends blocked on a subscriber
  // that is not processing or is stalled (de09b4d64, extended to stalled
  // subscribers by 5d436019a).
  const RELEASE_BLOCKED_SENDS: bool
  // A stop pauses a stalled reaction at once and interrupts its handling,
  // keeping the input unconfirmed (f540d68a0). Before that the stop
  // released the observers: a delivery the observer could not take
  // returned without being delivered, and the graph confirmed it.
  const INTERRUPT_STALLED_HANDLING: bool
  // The producer is a continuous model fed by a producer in the same stop:
  // the stop pauses it only once its input edge has drained, with nothing
  // in flight (advance_drains), instead of at once.
  const PRODUCER_HAS_UPSTREAM: bool
  // A candidate fix, not in the code: a subscriber's volatile edges are
  // switched off as soon as its processing ends in a whole-graph stop,
  // instead of when the whole stop begins (begin_stop_reply).
  const SWITCH_WHEN_PAUSED: bool

  // Closure in bounded.rs.
  type Closure = Open | Draining | Cancelled
  // A node's processing task: running, asked to quiesce, ended by a stop,
  // ended because its input or output ended, or failed.
  type Lifecycle = Running | Quiescing | Stopped | Exhausted | Failed

  type Producer = {
    lifecycle: Lifecycle,
    // Outputs taken so far; the next one is emitted + 1.
    emitted: int,
    // The output being sent on its edges; 0 when none.
    forwarding: int,
    // The edge it is sent on next; BRANCHES + 1 once every edge is done.
    branch: int,
    // That send waits for capacity.
    blocked: bool,
    // A stop released this producer's blocked sends (sends_released).
    released: bool,
    // Outputs confirmed by delivery_completed, in order.
    completed: List[int],
    // Outputs whose sending a stop abandoned.
    abandoned: Set[int],
  }

  type Pipe = {
    closure: Closure,
    // Accepted and not yet received, in order.
    buffer: List[int],
    // History: every accepted send, every receive, every cancel discard.
    accepted: List[int],
    received: List[int],
    discarded: List[int],
    // receive returned None.
    ended: bool,
    // How many sends it had accepted when it stopped being Open.
    closedAt: int,
    // The edge's switch (EdgeDelivery); always on without EDGE_SWITCH.
    on: bool,
    // Send outcomes by output: an EnqueueReceipt, a SendFailure whose
    // acceptance is NotAccepted or Unknown, or a skip while switched off.
    receipts: Set[int],
    notAccepted: Set[int],
    unknown: Set[int],
    skipped: Set[int],
  }

  type Subscriber = {
    lifecycle: Lifecycle,
    // The input received and not yet confirmed: in flight (DeliveryWork),
    // or kept by the reaction after an interrupted handling.
    holding: List[int],
    // Inputs whose handling ended and whose input progress was confirmed.
    confirmed: List[int],
    // Inputs actually handed over: to the observer, for a reaction with
    // observer-only deliveries.
    observed: List[int],
    // Inputs a stop interrupted (kept unconfirmed).
    interrupted: Set[int],
    // The observer is reading.
    reading: bool,
    // A stop released the observers (before f540d68a0).
    observersReleased: bool,
    // The stop's drain paused it (pause_for_drain).
    drained: bool,
  }

  type Control = {
    // The whole graph's stop for shutdown was requested, and completed.
    shutdown: bool,
    done: bool,
    stopsLeft: int,
  }

  var producer: Producer
  var pipes: int -> Pipe
  var subscribers: int -> Subscriber
  var control: Control

  pure val EDGES: Set[int] = 1.to(BRANCHES)
  pure val ALL: List[int] = range(1, MESSAGES + 1)

  pure def has(l: List[int], x: int): bool = l.indices().exists(i => l[i] == x)
  pure def first(l: List[int]): int = if (l.length() > 0) l[0] else 0
  pure def isPrefix(p: List[int], l: List[int]): bool =
    p.length() <= l.length() and p.indices().forall(i => p[i] == l[i])
  pure def increasing(l: List[int]): bool = 1.to(l.length() - 1).forall(i => l[i - 1] < l[i])

  pure def closed(p: Pipe): Pipe =
    if (p.closure == Open) { ...p, closure: Draining, closedAt: p.accepted.length() } else p
  pure def cancelled(p: Pipe): Pipe =
    { ...p, closure: Cancelled, closedAt: if (p.closure == Open) p.accepted.length() else p.closedAt }
  pure def withAccepted(p: Pipe, s: int): Pipe =
    { ...p, buffer: p.buffer.append(s), accepted: p.accepted.append(s) }

  def processing(e: int): bool =
    subscribers.get(e).lifecycle == Running or subscribers.get(e).lifecycle == Quiescing
  def producerProcessing: bool = producer.lifecycle == Running or producer.lifecycle == Quiescing
  def producerDone: bool = not(producerProcessing)
  def isOff(e: int): bool = EDGE_SWITCH and not(pipes.get(e).on)
  def hasRoom(e: int): bool = pipes.get(e).buffer.length() < CAPACITY
  def isOpen(e: int): bool = pipes.get(e).closure == Open
  // A reaction's delivery waits for an observer without capacity
  // (ObserverDelivery::stalled).
  def stalled(e: int): bool =
    OBSERVER_STALLS and processing(e) and subscribers.get(e).holding != List()
      and not(subscribers.get(e).reading)
  // PipeControl::is_idle of the bounded pipe: nothing buffered; a cancelled
  // pipe cannot prove it (an error, never true).
  def is_idle(e: int): bool = pipes.get(e).closure != Cancelled and pipes.get(e).buffer == List()

  action init = all {
    producer' = {
      lifecycle: Running, emitted: 0, forwarding: 0, branch: 0, blocked: false,
      released: false, completed: List(), abandoned: Set(),
    },
    pipes' = EDGES.mapBy(_ => {
      closure: Open, buffer: List(), accepted: List(), received: List(), discarded: List(),
      ended: false, closedAt: -1, on: true,
      receipts: Set(), notAccepted: Set(), unknown: Set(), skipped: Set(),
    }),
    subscribers' = EDGES.mapBy(_ => {
      lifecycle: Running, holding: List(), confirmed: List(), observed: List(),
      interrupted: Set(), reading: true, observersReleased: false, drained: false,
    }),
    control' = { shutdown: false, done: false, stopsLeft: if (STOPS) STOP_BUDGET else 0 },
  }

  // ---------------------------------------------------------------------
  // The producer (run_node and forward_emissions)

  // The producer takes its next output: Source::next, or a continuous
  // model's transform result. A quiescing producer takes none (the quiesce
  // check, and next raced with the quiesce).
  val emitEnabled =
    producer.lifecycle == Running and producer.forwarding == 0 and producer.emitted < MESSAGES

  action emit = all {
    emitEnabled,
    producer' = { ...producer, emitted: producer.emitted + 1, forwarding: producer.emitted + 1, branch: 1 },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  // A switched-off edge skips the output: neither accepted nor a failure
  // (EdgeDelivery::admit returns Skip; a send it interrupts is recorded as
  // skipped too).
  action skipBranch(e: int, s: int): bool = all {
    producer' = { ...producer, branch: producer.branch + 1, blocked: false },
    pipes' = pipes.set(e, { ...pipes.get(e), skipped: pipes.get(e).skipped.union(Set(s)) }),
    subscribers' = subscribers, control' = control,
  }

  // A definite failure (SendFailure whose acceptance is NotAccepted): the
  // send returned the envelope unaccepted, and the producer fails
  // (GraphError::Forward); its output stays unconfirmed.
  action failNotAccepted(e: int, s: int): bool = all {
    producer' = { ...producer, lifecycle: Failed, forwarding: 0, branch: 0, blocked: false },
    pipes' = pipes.set(e, { ...pipes.get(e), notAccepted: pipes.get(e).notAccepted.union(Set(s)) }),
    subscribers' = subscribers, control' = control,
  }

  // Acceptance with an EnqueueReceipt.
  action acceptWithReceipt(e: int, s: int): bool = all {
    producer' = { ...producer, branch: producer.branch + 1, blocked: false },
    pipes' = pipes.set(e, { ...withAccepted(pipes.get(e), s), receipts: pipes.get(e).receipts.union(Set(s)) }),
    subscribers' = subscribers, control' = control,
  }

  // An uncertain commit (acceptance Unknown): the envelope may or may not
  // be in the pipe, and the producer fails.
  action failUnknown(e: int, s: int, written: bool): bool = all {
    producer' = { ...producer, lifecycle: Failed, forwarding: 0, branch: 0, blocked: false },
    pipes' = pipes.set(e, {
      ...(if (written) withAccepted(pipes.get(e), s) else pipes.get(e)),
      unknown: pipes.get(e).unknown.union(Set(s)),
    }),
    subscribers' = subscribers, control' = control,
  }

  // An open pipe with room: the bounded pipe accepts. An abstract pipe with
  // uncertain acceptance may also fail, definitely or not.
  action acceptOrFail(e: int, s: int): bool =
    if (UNCERTAIN_ACCEPTANCE)
      any {
        acceptWithReceipt(e, s),
        failNotAccepted(e, s),
        failUnknown(e, s, true),
        failUnknown(e, s, false),
      }
    else acceptWithReceipt(e, s)

  // A released producer returns from its blocked send (sends_released wins
  // the race in run_node): the output stays unconfirmed.
  action abandon(s: int): bool = all {
    producer' = {
      ...producer, lifecycle: Stopped, forwarding: 0, branch: 0, blocked: false,
      abandoned: producer.abandoned.union(Set(s)),
    },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  action block: bool = all {
    producer' = { ...producer, blocked: true },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  // EnvelopeSender::send on the current branch. The bounded pipe checks
  // its closure first (a biased select), then waits for capacity; while it
  // waits, a released producer returns.
  val sendEnabled =
    producerProcessing and producer.forwarding > 0 and producer.branch <= BRANCHES
      and not(producer.blocked)

  action send = {
    val e = producer.branch
    val s = producer.forwarding
    all {
      sendEnabled,
      if (isOff(e)) skipBranch(e, s)
      else if (not(isOpen(e))) failNotAccepted(e, s)
      else if (hasRoom(e)) acceptOrFail(e, s)
      else if (producer.released) abandon(s)
      else block,
    }
  }

  // A blocked send completes: a close, cancel or receiver drop wakes it
  // with Closed (definitely not accepted); capacity frees; the edge is
  // switched off (EdgeDelivery::off); or a stop releases it. The send's own
  // result wins, then the switch, then the release (biased selects).
  val unblockEnabled =
    producer.blocked and producerProcessing
      and (not(isOpen(producer.branch)) or hasRoom(producer.branch) or isOff(producer.branch) or producer.released)

  action unblock = {
    val e = producer.branch
    val s = producer.forwarding
    all {
      unblockEnabled,
      if (not(isOpen(e))) failNotAccepted(e, s)
      else if (hasRoom(e)) acceptOrFail(e, s)
      else if (isOff(e)) skipBranch(e, s)
      else abandon(s),
    }
  }

  // ContinuousModel::delivery_completed: every branch is done.
  val deliveryCompletedEnabled =
    producerProcessing and producer.forwarding > 0 and producer.branch > BRANCHES

  action delivery_completed = all {
    deliveryCompletedEnabled,
    producer' = {
      ...producer, completed: producer.completed.append(producer.forwarding), forwarding: 0, branch: 0,
    },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  // pause_for_drain of a producer fed by another member of the stop: its
  // input edge has drained (FlowProgress::drained), so it is between
  // outputs. Its upstream may have sent any number of further inputs before
  // it was paused, so this may happen at any point between outputs.
  val producerDrainedEnabled =
    PRODUCER_HAS_UPSTREAM and control.shutdown and producer.lifecycle == Running and producer.forwarding == 0

  action pauseProducer = all {
    producerDrainedEnabled,
    producer' = { ...producer, lifecycle: Quiescing },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  // A quiescing producer with nothing in flight returns at its quiesce check.
  val quiescedEnabled = producer.lifecycle == Quiescing and producer.forwarding == 0

  action quiesced = all {
    quiescedEnabled,
    producer' = { ...producer, lifecycle: Stopped },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  // The producer's output ends (next returned None); the graph closes its
  // output pipes (completion.rs).
  val exhaustedEnabled =
    producer.lifecycle == Running and producer.forwarding == 0 and producer.emitted == MESSAGES

  action exhausted = all {
    exhaustedEnabled,
    producer' = { ...producer, lifecycle: Exhausted },
    pipes' = EDGES.mapBy(e => closed(pipes.get(e))),
    subscribers' = subscribers, control' = control,
  }

  // ---------------------------------------------------------------------
  // The subscribers

  // EnvelopeReceiver::receive of the bounded pipe: a cancelled pipe
  // discards what it buffered and returns None; otherwise the oldest
  // accepted envelope; None once closed and drained. An open, empty pipe
  // waits. A quiescing subscriber does not receive (its receive is raced
  // with the quiesce and dropped, which is cancellation-safe).
  def receiveEnabled(e: int): bool =
    subscribers.get(e).lifecycle == Running and subscribers.get(e).holding == List()
      and not(pipes.get(e).ended) and (pipes.get(e).closure != Open or pipes.get(e).buffer != List())

  action receive(e: int): bool = {
    val p = pipes.get(e)
    val sb = subscribers.get(e)
    all {
      receiveEnabled(e),
      if (p.closure == Cancelled)
        all {
          pipes' = pipes.set(e, { ...p, discarded: p.discarded.concat(p.buffer), buffer: List(), ended: true }),
          subscribers' = subscribers,
        }
      else if (p.buffer != List())
        all {
          pipes' = pipes.set(e, { ...p, buffer: p.buffer.tail(), received: p.received.append(first(p.buffer)) }),
          subscribers' = subscribers.set(e, { ...sb, holding: List(first(p.buffer)) }),
        }
      else
        all {
          pipes' = pipes.set(e, { ...p, ended: true }),
          subscribers' = subscribers,
        },
      producer' = producer, control' = control,
    }
  }

  // The subscriber handles its input and confirms it. A reaction with
  // observer-only deliveries waits while its observer is not reading;
  // before f540d68a0 a stop released the observers and the waiting
  // delivery returned without handing the input over.
  def handleEnabled(e: int): bool = {
    val sb = subscribers.get(e)
    processing(e) and sb.holding != List()
      and (not(OBSERVER_STALLS) or sb.reading or (not(INTERRUPT_STALLED_HANDLING) and sb.observersReleased))
  }

  action handle(e: int): bool = {
    val sb = subscribers.get(e)
    val x = first(sb.holding)
    val delivered = not(OBSERVER_STALLS) or sb.reading
    all {
      handleEnabled(e),
      subscribers' = subscribers.set(e, {
        ...sb,
        holding: List(),
        confirmed: sb.confirmed.append(x),
        observed: if (delivered) sb.observed.append(x) else sb.observed,
      }),
      producer' = producer, pipes' = pipes, control' = control,
    }
  }

  // A quiescing subscriber returns once its admitted input is handled; a
  // stalled reaction's handling is interrupted instead (interruptible_call),
  // and the input stays unconfirmed for its next start. A stop of this
  // subscriber alone then switches its volatile edges off; a whole-graph
  // stop switches them off only once every member has drained.
  def stoppedEnabled(e: int): bool =
    subscribers.get(e).lifecycle == Quiescing
      and (subscribers.get(e).holding == List() or (INTERRUPT_STALLED_HANDLING and stalled(e)))

  action stopped(e: int): bool = {
    val sb = subscribers.get(e)
    all {
      stoppedEnabled(e),
      subscribers' = subscribers.set(e, {
        ...sb,
        lifecycle: Stopped,
        interrupted: if (sb.holding != List()) sb.interrupted.union(Set(first(sb.holding))) else sb.interrupted,
      }),
      pipes' =
        if (EDGE_SWITCH and (not(control.shutdown) or SWITCH_WHEN_PAUSED)) pipes.set(e, { ...pipes.get(e), on: false })
        else pipes,
      producer' = producer, control' = control,
    }
  }

  // receive returned None and nothing is in flight: the subscriber's
  // processing ends.
  def inputEndedEnabled(e: int): bool =
    subscribers.get(e).lifecycle == Running and pipes.get(e).ended and subscribers.get(e).holding == List()

  action inputEnded(e: int): bool = all {
    inputEndedEnabled(e),
    subscribers' = subscribers.set(e, { ...subscribers.get(e), lifecycle: Exhausted }),
    producer' = producer, pipes' = pipes, control' = control,
  }

  // ---------------------------------------------------------------------
  // The stop drain (drain.rs)

  // release_blocked_sends: the quiescing producer has a subscriber that is
  // not processing, or is stalled.
  val releaseEnabled =
    RELEASE_BLOCKED_SENDS and control.shutdown and producer.lifecycle == Quiescing
      and not(producer.released) and EDGES.exists(e => not(processing(e)) or stalled(e))

  action release_blocked_sends = all {
    releaseEnabled,
    producer' = { ...producer, released: true },
    pipes' = pipes, subscribers' = subscribers, control' = control,
  }

  // advance_drains pauses a stalled subscriber at once (f540d68a0).
  def pauseStalledEnabled(e: int): bool =
    INTERRUPT_STALLED_HANDLING and control.shutdown and subscribers.get(e).lifecycle == Running and stalled(e)

  action pauseStalled(e: int): bool = all {
    pauseStalledEnabled(e),
    subscribers' = subscribers.set(e, { ...subscribers.get(e), lifecycle: Quiescing }),
    producer' = producer, pipes' = pipes, control' = control,
  }

  // pause_for_drain: once the producer no longer processes, a processing
  // subscriber is paused when its edge is drained (FlowProgress::drained:
  // nothing in flight and the pipe is_idle).
  def drainedEnabled(e: int): bool =
    control.shutdown and subscribers.get(e).lifecycle == Running and producerDone
      and is_idle(e) and subscribers.get(e).holding == List()

  action pause_for_drain(e: int): bool = all {
    drainedEnabled(e),
    subscribers' = subscribers.set(e, { ...subscribers.get(e), lifecycle: Quiescing, drained: true }),
    producer' = producer, pipes' = pipes, control' = control,
  }

  // The drain group has no member still processing: the stop completes.
  val stopCompletesEnabled =
    control.shutdown and not(control.done) and producerDone and EDGES.forall(e => not(processing(e)))

  action stopCompletes = all {
    stopCompletesEnabled,
    control' = { ...control, done: true },
    producer' = producer, pipes' = pipes, subscribers' = subscribers,
  }

  // ---------------------------------------------------------------------
  // The environment

  // PipeControl::close and PipeControl::cancel, at any time.
  action close(e: int): bool = all {
    PIPE_CONTROL,
    pipes.get(e).closure == Open,
    pipes' = pipes.set(e, closed(pipes.get(e))),
    producer' = producer, subscribers' = subscribers, control' = control,
  }

  action cancel(e: int): bool = all {
    PIPE_CONTROL,
    pipes.get(e).closure != Cancelled,
    pipes' = pipes.set(e, cancelled(pipes.get(e))),
    producer' = producer, subscribers' = subscribers, control' = control,
  }

  // The observer of a reaction stops or resumes reading.
  action stopReading(e: int): bool = all {
    OBSERVER_STALLS,
    subscribers.get(e).reading,
    subscribers' = subscribers.set(e, { ...subscribers.get(e), reading: false }),
    producer' = producer, pipes' = pipes, control' = control,
  }

  action resumeReading(e: int): bool = all {
    OBSERVER_STALLS,
    not(subscribers.get(e).reading),
    subscribers' = subscribers.set(e, { ...subscribers.get(e), reading: true }),
    producer' = producer, pipes' = pipes, control' = control,
  }

  // A stop of one running subscriber. No producer of it is in the stop, so
  // it is paused at once; before f540d68a0 its observers were released.
  action stopSubscriber(e: int): bool = all {
    STOPS,
    control.stopsLeft > 0,
    not(control.shutdown),
    subscribers.get(e).lifecycle == Running,
    subscribers' = subscribers.set(e, {
      ...subscribers.get(e), lifecycle: Quiescing, observersReleased: not(INTERRUPT_STALLED_HANDLING),
    }),
    control' = { ...control, stopsLeft: control.stopsLeft - 1 },
    producer' = producer, pipes' = pipes,
  }

  // A start of a stopped subscriber switches its edges on and reclaims its
  // observers.
  action startSubscriber(e: int): bool = all {
    STOPS,
    not(control.shutdown),
    subscribers.get(e).lifecycle == Stopped,
    subscribers' = subscribers.set(e, { ...subscribers.get(e), lifecycle: Running, observersReleased: false }),
    pipes' = pipes.set(e, { ...pipes.get(e), on: true }),
    producer' = producer, control' = control,
  }

  // Shutdown stops the whole graph (begin_drain): a producer with no
  // upstream in the stop is paused first; before f540d68a0 every observer
  // was released.
  action shutdown: bool = all {
    STOPS,
    not(control.shutdown),
    EDGES.forall(e => subscribers.get(e).lifecycle != Quiescing),
    control' = { ...control, shutdown: true },
    producer' =
      if (producer.lifecycle == Running and not(PRODUCER_HAS_UPSTREAM)) { ...producer, lifecycle: Quiescing }
      else producer,
    subscribers' =
      if (INTERRUPT_STALLED_HANDLING) subscribers
      else EDGES.mapBy(e => { ...subscribers.get(e), observersReleased: true }),
    pipes' = pipes,
  }

  // ---------------------------------------------------------------------
  // Steps

  action systemStep = {
    nondet e = EDGES.oneOf()
    any {
      emit, send, unblock, delivery_completed, quiesced, exhausted, pauseProducer,
      release_blocked_sends, stopCompletes,
      receive(e), handle(e), stopped(e), inputEnded(e), pauseStalled(e), pause_for_drain(e),
    }
  }

  action environmentStep = any {
    {
      nondet e = EDGES.oneOf()
      any { close(e), cancel(e), stopReading(e), resumeReading(e), stopSubscriber(e), startSubscriber(e) }
    },
    shutdown,
  }

  action step = any { systemStep, environmentStep }

  // No step of the producer, the subscribers or the graph is enabled: only
  // the environment can change anything.
  val quiescent =
    not(emitEnabled) and not(sendEnabled) and not(unblockEnabled) and not(deliveryCompletedEnabled)
      and not(quiescedEnabled) and not(exhaustedEnabled) and not(producerDrainedEnabled)
      and not(releaseEnabled) and not(stopCompletesEnabled)
      and EDGES.forall(e =>
        not(receiveEnabled(e)) and not(handleEnabled(e)) and not(stoppedEnabled(e))
          and not(inputEndedEnabled(e)) and not(pauseStalledEnabled(e)) and not(drainedEnabled(e)))

  // ---------------------------------------------------------------------
  // Safety

  // FIFO per stream (BoundedPipe; EnvelopeReceiver: "The negotiated FIFO
  // guarantee follows producer sequence"; EnvelopeSender: a host serializes
  // a producer's sends in sequence order): a subscriber receives the
  // accepted envelopes in the order they were accepted, which is the
  // producer's sequence.
  val fifo = EDGES.forall(e => isPrefix(pipes.get(e).received, pipes.get(e).accepted) and increasing(pipes.get(e).accepted))

  // A pipe loses and duplicates nothing it accepted: every accepted
  // envelope is received, discarded by a cancel (PipeControl::cancel "may
  // discard them"), or still buffered.
  val conservation = EDGES.forall(e =>
    pipes.get(e).accepted == pipes.get(e).received.concat(pipes.get(e).discarded).concat(pipes.get(e).buffer))

  // PipeControl::close "rejects new sends and drains accepted events";
  // EnvelopeReceiver::receive: "drain accepted events before returning None
  // on a graceful close". Only a cancel discards.
  val closeDrainsAccepted = EDGES.forall(e => {
    val p = pipes.get(e)
    (p.closure != Cancelled implies p.discarded == List())
      and ((p.ended and p.closure == Draining) implies p.received == p.accepted)
  })

  // EnvelopeReceiver::receive: "None means closed and drained, not
  // temporarily empty".
  val noneOnlyWhenClosedAndDrained = EDGES.forall(e =>
    pipes.get(e).ended implies (pipes.get(e).closure != Open and pipes.get(e).buffer == List()))

  // PipeControl::close and cancel: a pipe that is no longer open accepts no
  // send.
  val closedRejectsSends = EDGES.forall(e =>
    pipes.get(e).closure != Open implies pipes.get(e).accepted.length() == pipes.get(e).closedAt)

  // EnvelopeSender::send: "Success is acceptance only"; EnqueueReceipt:
  // "Providers construct a receipt only after actually accepting the event".
  val receiptMeansAccepted = EDGES.forall(e =>
    pipes.get(e).receipts.forall(s => has(pipes.get(e).accepted, s)))

  // SendFailure::acceptance: NotAccepted is definite nonacceptance.
  val notAcceptedMeansNotInPipe = EDGES.forall(e =>
    pipes.get(e).notAccepted.forall(s => not(has(pipes.get(e).accepted, s))))

  // SendFailure: "Volatile failures are definite nonacceptance"; the
  // bounded pipe never reports Unknown.
  val boundedFailuresAreDefinite = EDGES.forall(e => pipes.get(e).unknown == Set())

  // Backpressure: a pipe never buffers more than its capacity.
  val withinCapacity = EDGES.forall(e => pipes.get(e).buffer.length() <= CAPACITY)

  // ContinuousModel::delivery_completed is "Called only after every
  // outgoing branch accepted every envelope in this batch"; a switched-off
  // edge's skip is neither accepted nor a failure (forward_emissions).
  val deliveryCompletedAfterEveryBranch = producer.completed.indices().forall(i =>
    EDGES.forall(e => pipes.get(e).receipts.contains(producer.completed[i])
      or pipes.get(e).skipped.contains(producer.completed[i])))

  // A stop that abandons a blocked send leaves the output unconfirmed, to be
  // published again at the next start (run_node, release_blocked_sends).
  val abandonedStaysUnconfirmed = producer.abandoned.forall(s => not(has(producer.completed, s)))

  // A received input is confirmed or still held, never dropped: "Once an
  // input is admitted to a continuous model or reaction, its call ...
  // finish before stop hooks run", and an interrupted reaction keeps it
  // (ReactionBatchState).
  val receivedIsConfirmedOrHeld = EDGES.forall(e =>
    pipes.get(e).received == subscribers.get(e).confirmed.concat(subscribers.get(e).holding))

  // A reaction confirms only an input it handed over (Reaction::observer_delivery:
  // the graph "confirms and acknowledges nothing for" an abandoned handle).
  val confirmedWasHandedOver = EDGES.forall(e => subscribers.get(e).confirmed == subscribers.get(e).observed)

  // PipeControl::is_idle is the "Authoritative absence of buffered ...
  // deliveries", and "The graph separately waits for its received
  // deliveries to finish handling" (FlowProgress::drained). A subscriber the
  // stop's drain paused has handled everything its pipe accepted.
  val drainLeavesNothingBehind = EDGES.forall(e =>
    subscribers.get(e).drained implies (
      pipes.get(e).buffer == List() and subscribers.get(e).holding == List()
        and subscribers.get(e).confirmed == pipes.get(e).accepted))

  // ---------------------------------------------------------------------
  // Progress over quiescent states

  // Graceful stop (maintainers guide): "A stop waits only for subscribers
  // that are still processing"; a send blocked on one that is not is
  // abandoned. A requested shutdown that can make no further progress has
  // completed.
  val shutdownCompletes = (control.shutdown and quiescent) implies control.done

  // EnvelopeSender::send: "Receiver drop or runtime closure must wake
  // blocked capacity waiters and return Closed"; EnvelopeReceiver::receive:
  // "Dropping all senders or runtime closure must wake a waiting receiver".
  // PipeControl: "Implementations must wake pending operations".
  val closeWakesWaiters = quiescent implies (
    not(producer.blocked and producerProcessing and not(isOpen(producer.branch)))
      and EDGES.forall(e => not(subscribers.get(e).lifecycle == Running and subscribers.get(e).holding == List()
        and not(pipes.get(e).ended) and pipes.get(e).closure != Open)))

  // edge_delivery.rs: "An edge is switched off while its subscriber is
  // stopped or failed ... so the producer never waits for that subscriber."
  val stoppedSubscriberDoesNotHoldProducer = (quiescent and not(control.shutdown)) implies
    not(producer.blocked and producerProcessing and subscribers.get(producer.branch).lifecycle == Stopped)

  // Every output reached every subscriber and was confirmed.
  val allDelivered = producer.completed == ALL and EDGES.forall(e => subscribers.get(e).observed == ALL)

  // With nothing interfering, fan-out delivers everything: a slow branch
  // only backpressures its producer.
  val fanOutDeliversEverything = quiescent implies allDelivered

  // ---------------------------------------------------------------------
  // Liveness

  temporal fanOutEventuallyDelivers =
    weakFair(systemStep, (producer, pipes, subscribers, control)) implies eventually(allDelivered)

  temporal shutdownEventuallyCompletes =
    weakFair(systemStep, (producer, pipes, subscribers, control)) implies (control.shutdown leadsTo control.done)

  // ---------------------------------------------------------------------
  // Witnesses: each states the absence of a situation, and is expected to
  // be violated.

  // A send waits for capacity.
  val witnessNoBlockedSend = not(producer.blocked)
  // A pipe is full.
  val witnessNeverFull = EDGES.forall(e => pipes.get(e).buffer.length() < CAPACITY)
  // A close drains what it accepted and then ends the stream.
  val witnessNoDrainedClose = not(EDGES.exists(e =>
    pipes.get(e).closure == Draining and pipes.get(e).ended and pipes.get(e).received.length() >= 2))
  // A cancel discards a buffered envelope.
  val witnessNoDiscard = EDGES.forall(e => pipes.get(e).discarded == List())
  // A send is refused as definitely not accepted.
  val witnessNoNotAccepted = EDGES.forall(e => pipes.get(e).notAccepted == Set())
  // An uncertain send was in fact accepted.
  val witnessUnknownNeverAccepted = EDGES.forall(e =>
    pipes.get(e).unknown.forall(s => not(has(pipes.get(e).accepted, s))))
  // An uncertain send was in fact not accepted.
  val witnessUnknownAlwaysAccepted = EDGES.forall(e =>
    pipes.get(e).unknown.forall(s => has(pipes.get(e).accepted, s)))
  // Everything is delivered.
  val witnessNotAllDelivered = not(allDelivered)
  // Fan-out is not atomic: one branch accepted an output that a later
  // branch refused, so it stays unconfirmed.
  val witnessNoPartialFanOut = not(EDGES.exists(e1 => EDGES.exists(e2 =>
    pipes.get(e1).receipts.exists(s => pipes.get(e2).notAccepted.contains(s)))))
  // A shutdown completes after abandoning a blocked send.
  val witnessNoAbandonedSendAtShutdown = not(control.done and producer.abandoned != Set())
  // A switched-off edge skips an output.
  val witnessNoSkip = EDGES.forall(e => pipes.get(e).skipped == Set())
  // A shutdown completes while a reaction keeps an interrupted input.
  val witnessNoInputKeptAtShutdown = not(control.done and EDGES.exists(e => subscribers.get(e).holding != List()))
  // An input a stop interrupted is handed over after the reaction restarts.
  val witnessNoRedelivery = not(EDGES.exists(e =>
    subscribers.get(e).interrupted.exists(x => has(subscribers.get(e).observed, x))))
  // A shutdown completes.
  val witnessNoShutdown = not(control.done)
  // A send is blocked on a pipe that is no longer open, before it wakes.
  val witnessNoSendBlockedOnClosed = not(producer.blocked and not(isOpen(producer.branch)))
  // A subscriber waits on an empty pipe that is no longer open, before it
  // wakes.
  val witnessNoReceiverOnClosed = not(EDGES.exists(e =>
    subscribers.get(e).lifecycle == Running and subscribers.get(e).holding == List() and not(pipes.get(e).ended)
      and pipes.get(e).buffer == List() and pipes.get(e).closure != Open))
  // The producer confirms an output.
  val witnessNoDeliveryCompleted = producer.completed == List()
  // The producer is blocked on a subscriber that stopped, before it goes on.
  val witnessNoSendBlockedOnStopped =
    not(producer.blocked and subscribers.get(producer.branch).lifecycle == Stopped)
  // The stop's drain pauses a subscriber that handled what it was sent.
  val witnessNoDrainPause = not(EDGES.exists(e => subscribers.get(e).drained and pipes.get(e).accepted != List()))
}

// The bounded pipe's contract under arbitrary close and cancel.
// check: bounded_pipe invariant fifo holds
// check: bounded_pipe invariant conservation holds
// check: bounded_pipe invariant closeDrainsAccepted holds
// check: bounded_pipe invariant noneOnlyWhenClosedAndDrained holds
// check: bounded_pipe invariant closedRejectsSends holds
// check: bounded_pipe invariant receiptMeansAccepted holds
// check: bounded_pipe invariant notAcceptedMeansNotInPipe holds
// check: bounded_pipe invariant boundedFailuresAreDefinite holds
// check: bounded_pipe invariant withinCapacity holds
// check: bounded_pipe invariant closeWakesWaiters holds
// check: bounded_pipe invariant witnessNoBlockedSend violated -- witness: backpressure blocks a send
// check: bounded_pipe invariant witnessNeverFull violated -- witness: a pipe fills to capacity
// check: bounded_pipe invariant witnessNoDrainedClose violated -- witness: close drains, then None
// check: bounded_pipe invariant witnessNoDiscard violated -- witness: cancel discards
// check: bounded_pipe invariant witnessNoNotAccepted violated -- witness: a closed pipe refuses a send
// check: bounded_pipe invariant witnessNoSendBlockedOnClosed violated -- witness: a close finds a blocked send
// check: bounded_pipe invariant witnessNoReceiverOnClosed violated -- witness: a close finds a waiting receiver
module bounded_pipe {
  import pipe(
    BRANCHES = 1, MESSAGES = 3, CAPACITY = 2,
    PIPE_CONTROL = true, UNCERTAIN_ACCEPTANCE = false,
    STOPS = false, STOP_BUDGET = 0, OBSERVER_STALLS = false,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// The acceptance rules of the EnvelopeSender contract for a pipe whose
// commit can be uncertain.
// check: uncertain_acceptance invariant receiptMeansAccepted holds
// check: uncertain_acceptance invariant notAcceptedMeansNotInPipe holds
// check: uncertain_acceptance invariant fifo holds
// check: uncertain_acceptance invariant conservation holds
// check: uncertain_acceptance invariant witnessUnknownNeverAccepted violated -- witness: Unknown, yet accepted
// check: uncertain_acceptance invariant witnessUnknownAlwaysAccepted violated -- witness: Unknown, not accepted
// check: uncertain_acceptance invariant witnessNoNotAccepted violated -- witness: a definite refusal
module uncertain_acceptance {
  import pipe(
    BRANCHES = 1, MESSAGES = 2, CAPACITY = 1,
    PIPE_CONTROL = true, UNCERTAIN_ACCEPTANCE = true,
    STOPS = false, STOP_BUDGET = 0, OBSERVER_STALLS = false,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// Fan-out to two subscribers with nothing interfering.
// check: fan_out invariant deliveryCompletedAfterEveryBranch holds
// check: fan_out invariant fifo holds
// check: fan_out invariant receivedIsConfirmedOrHeld holds
// check: fan_out invariant fanOutDeliversEverything holds
// check: fan_out temporal fanOutEventuallyDelivers holds
// check: fan_out invariant witnessNotAllDelivered violated -- witness: everything is delivered
// check: fan_out invariant witnessNoBlockedSend violated -- witness: a slow branch backpressures the producer
module fan_out {
  import pipe(
    BRANCHES = 2, MESSAGES = 3, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = false, STOP_BUDGET = 0, OBSERVER_STALLS = false,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// Fan-out when a branch's pipe closes or is cancelled.
// check: fan_out_failure invariant deliveryCompletedAfterEveryBranch holds
// check: fan_out_failure invariant conservation holds
// check: fan_out_failure invariant witnessNoPartialFanOut violated -- witness: a later branch fails after an earlier one accepted
// check: fan_out_failure invariant witnessNoDeliveryCompleted violated -- witness: an output is confirmed
module fan_out_failure {
  import pipe(
    BRANCHES = 2, MESSAGES = 2, CAPACITY = 1,
    PIPE_CONTROL = true, UNCERTAIN_ACCEPTANCE = false,
    STOPS = false, STOP_BUDGET = 0, OBSERVER_STALLS = false,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// The current stop behaviour: edges switched with their subscriber, blocked
// sends released, a stalled reaction interrupted.
// check: current_stop invariant shutdownCompletes holds
// check: current_stop temporal shutdownEventuallyCompletes holds
// check: current_stop invariant stoppedSubscriberDoesNotHoldProducer holds
// check: current_stop invariant confirmedWasHandedOver holds
// check: current_stop invariant receivedIsConfirmedOrHeld holds
// check: current_stop invariant drainLeavesNothingBehind holds
// check: current_stop invariant abandonedStaysUnconfirmed holds
// check: current_stop invariant deliveryCompletedAfterEveryBranch holds
// check: current_stop invariant conservation holds
// check: current_stop invariant fifo holds
// check: current_stop invariant witnessNoShutdown violated -- witness: a shutdown completes
// check: current_stop invariant witnessNoAbandonedSendAtShutdown violated -- witness: a blocked send is abandoned
// check: current_stop invariant witnessNoSkip violated -- witness: a stopped subscriber's edge skips an output
// check: current_stop invariant witnessNoInputKeptAtShutdown violated -- witness: an interrupted input is kept
// check: current_stop invariant witnessNoRedelivery violated -- witness: an interrupted input is handed over after a restart
// check: current_stop invariant witnessNoBlockedSend violated -- witness: the producer blocks on a full pipe
// check: current_stop invariant witnessNoSendBlockedOnStopped violated -- witness: the producer is blocked on a stopped subscriber
// check: current_stop invariant witnessNoDrainPause violated -- witness: the drain pauses a subscriber
module current_stop {
  import pipe(
    BRANCHES = 1, MESSAGES = 3, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 1, OBSERVER_STALLS = true,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// The current stop behaviour with fan-out: a stopped subscriber does not
// hold back its sibling.
// check: current_stop_fan_out invariant shutdownCompletes holds
// check: current_stop_fan_out invariant stoppedSubscriberDoesNotHoldProducer holds
// check: current_stop_fan_out invariant deliveryCompletedAfterEveryBranch holds
// check: current_stop_fan_out invariant receivedIsConfirmedOrHeld holds
// check: current_stop_fan_out invariant witnessNoSkip violated -- witness: a stopped subscriber's edge skips an output
// check: current_stop_fan_out invariant witnessNoShutdown violated -- witness: a shutdown completes
// check: current_stop_fan_out invariant witnessNoSendBlockedOnStopped violated -- witness: the producer is blocked on a stopped subscriber
module current_stop_fan_out {
  import pipe(
    BRANCHES = 2, MESSAGES = 2, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 1, OBSERVER_STALLS = false,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// Before de09b4d64: no edge switch and no release. A producer blocked on a
// stopped subscriber's full pipe never returns, so shutdown never completes.
// check: before_release_blocked_sends invariant shutdownCompletes violated -- de09b4d64: a terminal stop now releases a send blocked on a stopped subscriber
module before_release_blocked_sends {
  import pipe(
    BRANCHES = 1, MESSAGES = 2, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 1, OBSERVER_STALLS = false,
    EDGE_SWITCH = false, RELEASE_BLOCKED_SENDS = false, INTERRUPT_STALLED_HANDLING = false,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// de09b4d64 as committed: the release alone, before edges were switched.
// check: release_without_edge_switch invariant shutdownCompletes holds
// check: release_without_edge_switch invariant abandonedStaysUnconfirmed holds
// check: release_without_edge_switch invariant witnessNoAbandonedSendAtShutdown violated -- witness: the release abandons the blocked send
module release_without_edge_switch {
  import pipe(
    BRANCHES = 1, MESSAGES = 2, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 1, OBSERVER_STALLS = false,
    EDGE_SWITCH = false, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = false,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// Before f540d68a0: a stop released a stalled reaction's observers, and the
// input its observer could not take was confirmed without being handed over.
// check: before_interrupt_stalled_handling invariant confirmedWasHandedOver violated -- f540d68a0: a stopped reaction's undelivered change is delivered again
// check: before_interrupt_stalled_handling invariant shutdownCompletes holds
// check: before_interrupt_stalled_handling invariant witnessNoShutdown violated -- witness: a shutdown completes
module before_interrupt_stalled_handling {
  import pipe(
    BRANCHES = 1, MESSAGES = 2, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 1, OBSERVER_STALLS = true,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = false,
    PRODUCER_HAS_UPSTREAM = false, SWITCH_WHEN_PAUSED = false
  ).*
}

// The current stop behaviour when the producer is a continuous model fed by
// another member of the stop: a subscriber stopped before the shutdown
// switches its edge off, so the producer is not held.
// check: current_stop_mid_chain invariant shutdownCompletes holds
// check: current_stop_mid_chain invariant stoppedSubscriberDoesNotHoldProducer holds
// check: current_stop_mid_chain invariant drainLeavesNothingBehind holds
// check: current_stop_mid_chain invariant witnessNoShutdown violated -- witness: a shutdown completes
// check: current_stop_mid_chain invariant witnessNoSendBlockedOnStopped violated -- witness: the producer is blocked on a stopped subscriber
module current_stop_mid_chain {
  import pipe(
    BRANCHES = 1, MESSAGES = 3, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 1, OBSERVER_STALLS = false,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = true, SWITCH_WHEN_PAUSED = false
  ).*
}

// The current stop behaviour with a stalled reaction behind a continuous
// model that is fed by another member of the stop. The stop pauses and
// interrupts the reaction, but the continuous model is paused only once its
// own input has drained, and its input stays in flight while its send waits
// on the reaction's full pipe; release_blocked_sends acts only on a paused
// producer, and the reaction's edge is switched off only once the whole stop
// has drained. The shutdown never completes, contrary to the maintainers
// guide: "An application that stops reading its channel therefore does not
// hold back a stop or shutdown."
// check: stalled_reaction_behind_continuous_model invariant shutdownCompletes violated -- CW-199: a stalled reaction holds back a whole-graph stop when its producer has an upstream in the stop
module stalled_reaction_behind_continuous_model {
  import pipe(
    BRANCHES = 1, MESSAGES = 3, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 0, OBSERVER_STALLS = true,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = true, SWITCH_WHEN_PAUSED = false
  ).*
}

// The candidate fix: the stalled reaction's edges are switched off as soon
// as its processing ends, so the continuous model's blocked send is
// abandoned as a skip and its input drains.
// check: switch_edges_when_paused invariant shutdownCompletes holds
// check: switch_edges_when_paused invariant confirmedWasHandedOver holds
// check: switch_edges_when_paused invariant deliveryCompletedAfterEveryBranch holds
// check: switch_edges_when_paused invariant witnessNoInputKeptAtShutdown violated -- witness: the stalled reaction keeps its interrupted input
// check: switch_edges_when_paused invariant witnessNoSkip violated -- witness: the producer's blocked send is abandoned as a skip
module switch_edges_when_paused {
  import pipe(
    BRANCHES = 1, MESSAGES = 3, CAPACITY = 1,
    PIPE_CONTROL = false, UNCERTAIN_ACCEPTANCE = false,
    STOPS = true, STOP_BUDGET = 0, OBSERVER_STALLS = true,
    EDGE_SWITCH = true, RELEASE_BLOCKED_SENDS = true, INTERRUPT_STALLED_HANDLING = true,
    PRODUCER_HAS_UPSTREAM = true, SWITCH_WHEN_PAUSED = true
  ).*
}
