// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// The recovery chain: how a producer, a stateful continuous model and a
// reaction each survive a process restart at any point through their own
// completion boundaries ("Recovery is a chain of completion boundaries" in
// lib/docs/computation-graph-maintainers-guide.md).
//
// What it covers.
// - A producer holds INPUTS accepted changes in its history and sends them in
//   order over an in-memory edge to a stateful continuous model. Its port view
//   confirms the input progress the continuous model committed and published;
//   the producer releases history only up to that position and, after a
//   restart, reads again from it.
// - The continuous model commits its state, its committed input progress and
//   its saved output (the outbox, keyed by the output's logical sequence) in
//   one transaction (atomic publication), or in two writes (explicit
//   non-atomic publication, with or without the pending-publication marker).
//   Its input progress drops a repeated change. A process restart, or a
//   reconstruction after an uncertain commit, reloads it from storage; it then
//   replays its unconfirmed output first, with the same logical identity and
//   a new transport sequence.
// - Each output goes to two branches: the reaction's pipe (a lossless
//   in-memory pipe, or a durable retained journal with explicit
//   acknowledgement) and a second subscriber's durable journal. The graph
//   refuses an emission whose sequence is not above the last its port carried
//   in this process, and calls delivery_completed only after every branch
//   accepted the output and, when the producer confirms on handling, after the
//   reaction handled it or its edge switched off. delivery_completed commits
//   the confirmation.
// - The reaction declares its ReactionCompletion. A Handled reaction delivers
//   each input through a DeliveryRunner in external mode: the runner records
//   the input's receipt, runs the input's operations one at a time under
//   stable operation IDs and records each completion in its own commit; the
//   node acknowledges the input only once all are recorded, and retries a
//   failed operation in place. An Accepted reaction's handler only queues the
//   input for the reaction's own worker. The reaction may stop or fail while
//   the continuous model waits for it: the graph switches its edges off.
// - The destination applies operations and deduplicates them by operation ID.
// - A process restart at any point discards volatile state: in-memory pipes,
//   the components' objects, the producer's reading position, the graph's
//   per-port sequence record and the reaction's own queue. An interrupted
//   commit is resolved either way by the interleaving. A commit may also fail
//   uncertainly while the process runs on: storage may or may not hold it, and
//   its owner is fenced until it is reconstructed.
// - What assess answers for this chain under
//   RecoveryScope::Failure(FailureMode::ProcessRestart), and whether the model
//   keeps each guarantee assess accepts.
//
// DrasiLib symbols (paths under lib/src/graph unless noted):
// - recovery.rs: RecoveryScope, RecoveryGuarantee, ComponentRecovery
//   (admitted, transactional, with_committed_progress, with_port_progress);
//   engine/recovery.rs: assess and transport;
// - recovery/source_progress.rs: QuerySourceProgress::port_view and
//   CommittedProgressPublication::publish_committed; engine/port_progress.rs:
//   the confirmed position, saved before it is published;
// - component/contract.rs: ContinuousModel (transform, delivery_completed,
//   has_pending_emissions, continue_transform) and Reaction::completion;
// - engine/processing.rs: run_node; engine/emissions.rs: forward_emissions,
//   validate_emissions, HandlingTicket and handled; engine/flow.rs:
//   FlowProgress; engine/controller/wiring.rs: confirms_on_handling;
//   engine/edge_delivery.rs: EdgeDelivery::released and
//   Graph::switch_subscriber, called at a stop request
//   (engine/controller/stop.rs) and a failure (engine/controller/completion.rs);
//   engine/controller/launch.rs and component/hooks.rs:
//   StartContext::output_sequence_floors;
// - continuous_models/middleware_recovery.rs: TransformStore, DrasiLib's own
//   atomic publication (its journal and its HEAD, EMISSION and CONFIRMED
//   markers);
// - delivery.rs: DeliveryRunner (deliver, Ledger::admit, receipts,
//   DeliveryError::Pending, ReplayRejection::ReceiptExpired,
//   recovery_required);
// - engine/validation.rs: validate_edge_contract;
//   components/contracts/src/graph/ports.rs: validate_reaction_completion;
//   components/contracts/src/wire/component_data.rs: ReactionCompletion;
// - core/src/graph/indexes.rs: StateStore, IndexBundle and
//   atomic_result_transaction; core/src/graph/operation.rs: in_operation
//   (rollback and fencing); core-types/src/interface/durability.rs:
//   StorageDurability, FailureSurvival and FailureMode::ProcessRestart.
//
// Abstractions.
// - One producer, one continuous model, one reaction and one second branch.
//   Each input change yields one output.
// - The continuous model's state is the list of input positions it applied.
//   Its state writes are incremental; its progress and outbox writes set a
//   position.
// - The output's incarnation is kept with the continuous model's data
//   (OutputDurability in engine/emissions.rs), so its positions compare by
//   sequence. The continuous model restarts its emission counter from its
//   saved outputs, the least StartContext::output_sequence_floors allows;
//   TransformStore also commits each replay's emission, which makes the floor
//   redundant for it.
// - The port view has one member, the continuous model. After an in-process
//   reconstruction the continuous model receives the producer's changes again
//   from its committed position; catch_up.qnt models how.
// - The second branch's journal recognizes a repeated logical output; what
//   reads it is not modeled.
// - The reaction stops or fails only while the continuous model waits for it,
//   and nothing is sent on its switched-off edge: skips and catch-up are
//   catch_up.qnt's.
// - Not modeled: stops of the producer and the continuous model,
//   reconfiguration and changes of output bindings (OutputBindings), resets,
//   a drain that rebuilds a recovery domain from new state (whose numbering
//   starts from that state, 1fe743043), an uncertain receipt commit,
//   transactional delivery, receipt windows, skip policies and
//   SharedStorageGroup.
//
// Behavior switches: ATOMIC_PUBLICATION, PENDING_MARKER, CONFIRM_ON_HANDLING
// (64daa4cd4fe10fd3be176597a927a48db4c5750b), SEQUENCE_FLOORS (450e67e52), FENCING (6f5fa194f) and
// ACKNOWLEDGE_ACCEPTED (a configuration DrasiLib refuses). Declarations:
// COMPLETION, RETAINED_PIPE, DURABLE_ADMISSION, PORT_VIEW and
// DESTINATION_DEDUP.
//
// Bounds: INPUTS changes, OPERATIONS operations per output, MAX_RESTARTS
// process restarts, MAX_UNCERTAIN uncertain commits (the continuous model's
// or the DeliveryRunner's), MAX_HANDLER_FAILURES failed operations and
// MAX_REACTION_STOPS stops or failures of the reaction. The producer's edge
// holds one change and the reaction's pipe two.

module recovery_chain {
  // ---------------------------------------------------------------------
  // Types
  // ---------------------------------------------------------------------

  // What the continuous model's object is doing. The argument is an output's
  // logical sequence, or for Publishing the input whose output it writes.
  type Phase =
    | Idle                   // takes its next input, or replays saved output
    | Publishing(int)        // non-atomic: state and progress written, output not yet
    | ToReaction(int)        // forward_emissions: the reaction's branch
    | ToBranch(int)          // forward_emissions: the second branch
    | AwaitingHandling(int)  // the handling ticket (confirms_on_handling)
    | Completing(int)        // delivery_completed
    | Fenced                 // an uncertain commit fenced it
    | Failed                 // failed explicitly

  type Producer = {
    released: int,       // durable: history released up to this position
    viewConfirmed: int,  // durable: the port view's saved confirmation
    sent: int,           // the last position sent on the edge in this process
    taken: int,          // the last position the continuous model took from the edge
  }

  // The continuous model's storage: one IndexBundle of a StateStore.
  type Store = {
    applied: List[int],  // the input positions its state reflects, in order
    input: int,          // committed input progress
    outbox: List[int],   // saved output: the input of logical sequence 1, 2, ...
    confirmed: int,      // the last logical sequence delivery_completed confirmed
    marker: bool,        // pending publication (explicit non-atomic publication)
  }

  // The continuous model's object, and the graph's record of its output port.
  type Model = {
    phase: Phase,
    input: int,       // its committed input progress, as published
    outputs: int,     // its saved outputs, as it knows them
    confirmed: int,   // its confirmed outputs, as it knows them
    emitted: int,     // its emission counter: the last transport sequence it numbered
    portLast: int,    // the graph's: the last sequence the port carried in this process
    unresolved: bool, // an uncertain commit is not yet resolved
  }

  type Reaction = {
    on: bool,          // its edges are on: it runs (off: stopped or failed)
    current: int,      // the input it is delivering, kept on its instance lease (0: none)
    handlerOk: bool,   // the handler completed the next operation; the runner has not recorded it
    fenced: bool,      // the DeliveryRunner's owner is fenced (recovery_required)
    refused: bool,     // the DeliveryRunner refused the input (Pending or ReceiptExpired)
    queued: List[int], // an Accepted reaction's own work queue
  }

  type Destination = {
    applied: Set[(int, int)], // operation IDs (logical sequence, ordinal) that took effect
    repeated: bool,           // an operation ID reached it again
    twice: bool,              // an operation took effect twice
  }

  type Environment = { restarts: int, uncertain: int, failures: int, reactionStops: int }

  // History, for the properties and witnesses.
  type History = {
    admissionLost: bool,     // a restart lost an accepted change the producer held
    workWhileFenced: bool,   // the continuous model worked with an uncertain commit unresolved
    servedUnfinished: bool,  // the continuous model reopened unfinished publication as current
    numberingRefused: bool,  // the graph refused an emission's sequence
    retainedAtRestart: bool, // a restart happened while the producer held an uncommitted change
    droppedRepeat: bool,     // the continuous model's input progress dropped a repeat
    replayed: bool,          // the continuous model replayed saved output
    reconstructed: bool,     // a fenced continuous model was reconstructed
    floorUsed: bool,         // the graph's floor raised a reconstructed model's numbering
    failedMidBatch: bool,    // an operation after an input's first failed
  }

  // ---------------------------------------------------------------------
  // Constants
  // ---------------------------------------------------------------------

  const INPUTS: int
  const OPERATIONS: int
  const MAX_RESTARTS: int
  const MAX_UNCERTAIN: int
  const MAX_HANDLER_FAILURES: int
  // The reaction may stop or fail (its edges switch off) this many times,
  // only while the continuous model waits for it to handle an output.
  const MAX_REACTION_STOPS: int

  // The reaction's ReactionCompletion, "Accepted" or "Handled": what its
  // successful handler proves. A Handled reaction has an exactly-once input
  // delivered through a DeliveryRunner.
  const COMPLETION: str
  // The reaction's pipe is a durable retained journal (backpressure retention,
  // strict gaps, explicit acknowledgement) rather than a lossless bounded
  // in-memory pipe.
  const RETAINED_PIPE: bool
  // The producer's admission survives a process restart
  // (ComponentRecovery::admitted with StorageDurability::LOCAL_PROCESS_RESTART).
  const DURABLE_ADMISSION: bool
  // The producer binds its own port view and releases history only up to its
  // confirmed position. Without one it releases a change once its edge
  // accepted it, and reads again from there.
  const PORT_VIEW: bool
  // The continuous model's checkpoint, outbox and live results take part in
  // its bundle's session transaction (ComponentRecovery::transactional);
  // otherwise it publishes explicitly in two writes.
  const ATOMIC_PUBLICATION: bool
  // Explicit non-atomic publication marks pending publication and refuses
  // unfinished state on recovery.
  const PENDING_MARKER: bool
  // The destination deduplicates by operation ID.
  const DESTINATION_DEDUP: bool
  // A replaying continuous model confirms an output to a Handled reaction's
  // exactly-once input over a lossless in-memory pipe only once the reaction
  // handled it (confirms_on_handling, 64daa4cd4fe10fd3be176597a927a48db4c5750b).
  const CONFIRM_ON_HANDLING: bool
  // START passes each output port's last sequence in this process
  // (StartContext::output_sequence_floors, 450e67e52).
  const SEQUENCE_FLOORS: bool
  // An uncertain commit fences its owner until reconstruction (in_operation;
  // 6f5fa194f). Without it the owner takes the failure as a rollback.
  const FENCING: bool
  // A configuration DrasiLib refuses: an Accepted reaction on a retained pipe,
  // whose acknowledgement completes as handled when the handler returns.
  const ACKNOWLEDGE_ACCEPTED: bool

  pure val PIPE_CAPACITY = 2

  // ---------------------------------------------------------------------
  // State
  // ---------------------------------------------------------------------

  var prod: Producer
  var store: Store
  var cm: Model
  // The reaction's pipe: in-memory, or durable when RETAINED_PIPE.
  var pipe: List[int]
  // Durable: what the second branch's journal stored.
  var branch: Set[int]
  var rx: Reaction
  // Durable: the DeliveryRunner's ledger, the completed operations of each
  // logical sequence it holds a receipt for (-1: no receipt).
  var ledger: int -> int
  // Durable.
  var dest: Destination
  // The reaction's inputs the graph acknowledged as handled.
  var claimed: Set[int]
  var env: Environment
  var hist: History

  val vars = (prod, store, cm, pipe, branch, rx, ledger, dest, claimed, env, hist)

  // ---------------------------------------------------------------------
  // Helpers
  // ---------------------------------------------------------------------

  pure def imax(a: int, b: int): int = if (a > b) a else b
  pure def has(l: List[int], x: int): bool = l.indices().exists(i => l[i] == x)
  pure def first(l: List[int]): int = if (l.length() > 0) l[0] else 0

  pure def outputIn(p: Phase): int = match p {
    | ToReaction(s) => s
    | ToBranch(s) => s
    | AwaitingHandling(s) => s
    | Completing(s) => s
    | _ => 0
  }
  pure def publishingInput(p: Phase): int = match p { | Publishing(x) => x | _ => 0 }
  pure def isToReaction(p: Phase): bool = match p { | ToReaction(_) => true | _ => false }
  pure def isToBranch(p: Phase): bool = match p { | ToBranch(_) => true | _ => false }
  pure def isAwaiting(p: Phase): bool = match p { | AwaitingHandling(_) => true | _ => false }
  pure def isCompleting(p: Phase): bool = match p { | Completing(_) => true | _ => false }

  // The producer confirms each output only once the reaction handled it
  // (confirms_on_handling): a lossless in-memory pipe into a Handled
  // reaction's exactly-once input, from a continuous model that replays.
  pure val awaitsHandling = CONFIRM_ON_HANDLING and not(RETAINED_PIPE) and COMPLETION == "Handled"

  // A commit's outcome: committed, or uncertain with storage holding it
  // ("applied") or not ("lost").
  val commitOutcomes: Set[str] =
    if (env.uncertain < MAX_UNCERTAIN) Set("ok", "applied", "lost") else Set("ok")

  // A handler call's outcome. A failure may come after the effect (a lost
  // reply) or before it.
  val handlerOutcomes: Set[str] =
    if (env.failures < MAX_HANDLER_FAILURES) Set("ok", "failedAfterEffect", "failedBeforeEffect")
    else Set("ok")

  // The writes that processing input x commits, at the object's next logical
  // sequence after `outputs`. Atomic publication writes state, input progress
  // and saved output together; a write at a logical sequence the outbox
  // already holds replaces that entry. Explicit non-atomic publication first
  // writes state and input progress, with the pending-publication marker.
  pure def processed(st: Store, outputs: int, x: int): Store =
    if (ATOMIC_PUBLICATION)
      { ...st, applied: st.applied.append(x), input: x,
        outbox: if (st.outbox.length() > outputs) st.outbox else st.outbox.append(x) }
    else { ...st, applied: st.applied.append(x), input: x, marker: PENDING_MARKER }

  // The object after its commit of input x was confirmed.
  pure def committed(m: Model, x: int): Model =
    if (ATOMIC_PUBLICATION)
      { ...m, phase: ToReaction(m.outputs + 1), input: x, outputs: m.outputs + 1 }
    else { ...m, phase: Publishing(x) }

  // The object after an uncertain commit: fenced or, without fencing, as if
  // the commit had rolled back.
  pure def uncertainCommit(m: Model): Model =
    if (FENCING) { ...m, phase: Fenced, unresolved: true } else { ...m, unresolved: true }

  // The destination applies an operation, once per operation ID when it
  // deduplicates.
  pure def applyOperation(d: Destination, op: (int, int)): Destination =
    if (d.applied.contains(op)) { ...d, repeated: true, twice: d.twice or not(DESTINATION_DEDUP) }
    else { ...d, applied: d.applied.union(Set(op)) }

  def effectsDone(s: int): bool = 1.to(OPERATIONS).forall(i => dest.applied.contains((s, i)))

  // ---------------------------------------------------------------------
  // Initial state
  // ---------------------------------------------------------------------

  action init = all {
    prod' = { released: 0, viewConfirmed: 0, sent: 0, taken: 0 },
    store' = { applied: List(), input: 0, outbox: List(), confirmed: 0, marker: false },
    cm' = {
      phase: Idle, input: 0, outputs: 0, confirmed: 0, emitted: 0, portLast: 0, unresolved: false,
    },
    pipe' = List(),
    branch' = Set(),
    rx' = { on: true, current: 0, handlerOk: false, fenced: false, refused: false, queued: List() },
    ledger' = 0.to(INPUTS).mapBy(_ => -1),
    dest' = { applied: Set(), repeated: false, twice: false },
    claimed' = Set(),
    env' = { restarts: 0, uncertain: 0, failures: 0, reactionStops: 0 },
    hist' = {
      admissionLost: false, workWhileFenced: false, servedUnfinished: false,
      numberingRefused: false, retainedAtRestart: false, droppedRepeat: false,
      replayed: false, reconstructed: false, floorUsed: false, failedMidBatch: false,
    },
  }

  // ---------------------------------------------------------------------
  // The producer and its port view
  // ---------------------------------------------------------------------

  // The producer sends its next change on its edge, which holds one. It reads
  // on after any position it has released, which its subscriber committed.
  val nextToSend = imax(prod.sent, prod.released) + 1
  val canSend = prod.sent == prod.taken and nextToSend <= INPUTS
  action send = all {
    canSend,
    prod' = { ...prod,
      sent: nextToSend,
      taken: nextToSend - 1,
      released: if (PORT_VIEW) prod.released else nextToSend,
    },
    store' = store, cm' = cm, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger,
    dest' = dest, claimed' = claimed, env' = env, hist' = hist,
  }

  // The port view saves the progress its running member published, then
  // publishes it; the producer releases its history up to it.
  val modelRunning = cm.phase != Fenced and cm.phase != Failed
  val canConfirmView = PORT_VIEW and modelRunning and cm.input > prod.viewConfirmed
  action confirmView = all {
    canConfirmView,
    prod' = { ...prod, viewConfirmed: cm.input, released: cm.input },
    store' = store, cm' = cm, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger,
    dest' = dest, claimed' = claimed, env' = env, hist' = hist,
  }

  // ---------------------------------------------------------------------
  // The continuous model
  // ---------------------------------------------------------------------

  // It takes its next input once it holds no unconfirmed output. A repeat is
  // dropped; a new change is processed and committed.
  val canTake = and {
    cm.phase == Idle,
    cm.confirmed == cm.outputs,
    prod.taken < prod.sent,
  }
  action take = {
    val x = prod.taken + 1
    nondet outcome = commitOutcomes.oneOf()
    all {
      canTake,
      if (x <= cm.input) all {
        prod' = { ...prod, taken: x },
        store' = store,
        cm' = cm,
        env' = env,
        hist' = { ...hist,
          droppedRepeat: true,
          workWhileFenced: hist.workWhileFenced or cm.unresolved,
        },
      } else all {
        prod' = { ...prod, taken: if (outcome != "ok" and not(FENCING)) x - 1 else x },
        store' = if (outcome == "lost") store else processed(store, cm.outputs, x),
        cm' = if (outcome == "ok") committed(cm, x) else uncertainCommit(cm),
        env' = if (outcome == "ok") env else { ...env, uncertain: env.uncertain + 1 },
        hist' = { ...hist, workWhileFenced: hist.workWhileFenced or cm.unresolved },
      },
      pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger, dest' = dest, claimed' = claimed,
    }
  }

  // Explicit non-atomic publication's second write: the saved output, which
  // clears the marker. Its progress is published only then.
  val canPublish = publishingInput(cm.phase) > 0
  action publish = {
    val x = publishingInput(cm.phase)
    nondet outcome = commitOutcomes.oneOf()
    all {
      canPublish,
      store' = if (outcome == "lost") store else { ...store,
        outbox: if (store.outbox.length() > cm.outputs) store.outbox else store.outbox.append(x),
        marker: false,
      },
      cm' = if (outcome == "ok")
              { ...cm, phase: ToReaction(cm.outputs + 1), input: x, outputs: cm.outputs + 1 }
            else uncertainCommit(cm),
      env' = if (outcome == "ok") env else { ...env, uncertain: env.uncertain + 1 },
      hist' = { ...hist, workWhileFenced: hist.workWhileFenced or cm.unresolved },
      prod' = prod, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger, dest' = dest,
      claimed' = claimed,
    }
  }

  // forward_emissions, first branch: validate_emissions numbers the emission
  // above the last sequence its port carried, or fails the node ("output
  // sequence must strictly increase"); then the reaction's pipe accepts it.
  // A send on a switched-off edge would be skipped and recorded, which
  // catch_up.qnt models; here the reaction's edge is off only while the
  // continuous model waits for it, and no instance sends meanwhile.
  val canSendToReaction = and {
    isToReaction(cm.phase),
    pipe.length() < PIPE_CAPACITY,
    rx.on,
  }
  action sendToReaction = {
    val s = outputIn(cm.phase)
    val t = cm.emitted + 1
    all {
      canSendToReaction,
      if (t <= cm.portLast) all {
        cm' = { ...cm, phase: Failed },
        pipe' = pipe,
        hist' = { ...hist,
          numberingRefused: true,
          workWhileFenced: hist.workWhileFenced or cm.unresolved,
        },
      } else all {
        cm' = { ...cm, phase: ToBranch(s), emitted: t, portLast: t },
        pipe' = pipe.append(s),
        hist' = { ...hist, workWhileFenced: hist.workWhileFenced or cm.unresolved },
      },
      prod' = prod, store' = store, branch' = branch, rx' = rx, ledger' = ledger, dest' = dest,
      claimed' = claimed, env' = env,
    }
  }

  // forward_emissions, second branch: its durable journal accepts the output
  // and recognizes a repeated logical output. Then the handling ticket, if
  // any, is awaited.
  val canSendToBranch = isToBranch(cm.phase)
  action sendToBranch = {
    val s = outputIn(cm.phase)
    all {
      canSendToBranch,
      branch' = branch.union(Set(s)),
      cm' = { ...cm, phase: if (awaitsHandling) AwaitingHandling(s) else Completing(s) },
      hist' = { ...hist, workWhileFenced: hist.workWhileFenced or cm.unresolved },
      prod' = prod, store' = store, pipe' = pipe, rx' = rx, ledger' = ledger, dest' = dest,
      claimed' = claimed, env' = env,
    }
  }

  // The handling wait ends once the reaction handled everything it was sent
  // (its pipe is empty and it holds no input), or once its edge is off
  // because it stopped or failed (EdgeDelivery::released): "a producer that
  // confirms its output only once the subscriber has handled it stops waiting
  // then, as it never waits for a stopped subscriber".
  val canFinishWaiting = and {
    isAwaiting(cm.phase),
    not(rx.on) or (pipe.length() == 0 and rx.current == 0),
  }
  action finishWaiting = all {
    canFinishWaiting,
    cm' = { ...cm, phase: Completing(outputIn(cm.phase)) },
    prod' = prod, store' = store, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger,
    dest' = dest, claimed' = claimed, env' = env, hist' = hist,
  }

  // delivery_completed: the continuous model commits the output's
  // confirmation and clears it from its pending output.
  val canComplete = isCompleting(cm.phase)
  action complete = {
    val s = outputIn(cm.phase)
    nondet outcome = commitOutcomes.oneOf()
    all {
      canComplete,
      store' = if (outcome == "lost") store else { ...store, confirmed: s },
      cm' = if (outcome == "ok") { ...cm, phase: Idle, confirmed: s }
            else if (FENCING) { ...cm, phase: Fenced, unresolved: true }
            else { ...cm, phase: Idle, unresolved: true },
      env' = if (outcome == "ok") env else { ...env, uncertain: env.uncertain + 1 },
      hist' = { ...hist, workWhileFenced: hist.workWhileFenced or cm.unresolved },
      prod' = prod, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger, dest' = dest,
      claimed' = claimed,
    }
  }

  // Restart replay: has_pending_emissions and continue_transform send the
  // oldest unconfirmed output again before any new input.
  val canReplay = cm.phase == Idle and cm.confirmed < cm.outputs
  action replayPending = all {
    canReplay,
    cm' = { ...cm, phase: ToReaction(cm.confirmed + 1) },
    hist' = { ...hist, replayed: true, workWhileFenced: hist.workWhileFenced or cm.unresolved },
    prod' = prod, store' = store, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger,
    dest' = dest, claimed' = claimed, env' = env,
  }

  // A fenced continuous model is reconstructed in the same process: a new
  // object loads its committed state, which resolves the uncertainty, and
  // numbers its emissions above the floor the graph passes at START. It
  // refuses a pending-publication marker. The producer's changes reach it
  // again from its committed position.
  val canReconstruct = cm.phase == Fenced
  action reconstruct = {
    val outputs = store.outbox.length()
    val unfinished = not(ATOMIC_PUBLICATION) and store.applied.length() > outputs
    val from = imax(store.input, prod.released)
    all {
      canReconstruct,
      cm' = {
        phase: if (store.marker) Failed else Idle,
        input: store.input,
        outputs: outputs,
        confirmed: store.confirmed,
        emitted: if (SEQUENCE_FLOORS) imax(outputs, cm.portLast) else outputs,
        portLast: cm.portLast,
        unresolved: false,
      },
      prod' = { ...prod, taken: from, sent: imax(prod.sent, from) },
      hist' = { ...hist,
        reconstructed: true,
        servedUnfinished: hist.servedUnfinished or (unfinished and not(store.marker)),
        floorUsed: hist.floorUsed
          or (SEQUENCE_FLOORS and not(store.marker) and cm.portLast > outputs),
      },
      store' = store, pipe' = pipe, branch' = branch, rx' = rx, ledger' = ledger, dest' = dest,
      claimed' = claimed, env' = env,
    }
  }

  // ---------------------------------------------------------------------
  // The reaction
  // ---------------------------------------------------------------------

  val reactionFree = COMPLETION == "Handled" and rx.on and not(rx.fenced) and not(rx.refused)

  // A Handled reaction takes its next input (a retained journal keeps it until
  // it is acknowledged). The DeliveryRunner resumes an input it holds a
  // receipt for at its first unfinished operation. It records a new input's
  // receipt before any destination work, and refuses one while an earlier
  // receipt is unfinished (Pending) or a later one exists (ReceiptExpired).
  val canReactionTake = reactionFree and rx.current == 0 and pipe.length() > 0
  action reactionTake = {
    val s = first(pipe)
    val receipt = ledger.get(s)
    val unfinished = 1.to(INPUTS).exists(k => ledger.get(k) >= 0 and ledger.get(k) < OPERATIONS)
    val later = 1.to(INPUTS).exists(k => k > s and ledger.get(k) >= 0)
    val refuse = receipt < 0 and (unfinished or later)
    all {
      canReactionTake,
      pipe' = if (RETAINED_PIPE) pipe else pipe.slice(1, pipe.length()),
      rx' = { ...rx, current: s, refused: refuse },
      ledger' = if (receipt < 0 and not(refuse)) ledger.set(s, 0) else ledger,
      prod' = prod, store' = store, cm' = cm, branch' = branch, dest' = dest, claimed' = claimed,
      env' = env, hist' = hist,
    }
  }

  // The handler performs the input's next unconfirmed operation under its
  // stable operation ID. On failure the runner keeps the completed prefix and
  // the node retries the same input: no later operation runs.
  val canHandle = and {
    reactionFree,
    rx.current > 0,
    not(rx.handlerOk),
    ledger.get(rx.current) < OPERATIONS,
  }
  action handle = {
    val s = rx.current
    val i = ledger.get(s) + 1
    nondet outcome = handlerOutcomes.oneOf()
    all {
      canHandle,
      dest' = if (outcome == "failedBeforeEffect") dest else applyOperation(dest, (s, i)),
      rx' = { ...rx, handlerOk: outcome == "ok" },
      env' = if (outcome == "ok") env else { ...env, failures: env.failures + 1 },
      hist' = { ...hist, failedMidBatch: hist.failedMidBatch or (outcome != "ok" and i > 1) },
      prod' = prod, store' = store, cm' = cm, pipe' = pipe, branch' = branch, ledger' = ledger,
      claimed' = claimed,
    }
  }

  // The runner commits the operation's completion. An uncertain commit fences
  // the runner's owner.
  val canSave = reactionFree and rx.handlerOk
  action save = {
    val s = rx.current
    nondet outcome = commitOutcomes.oneOf()
    all {
      canSave,
      ledger' = if (outcome == "lost") ledger else ledger.set(s, ledger.get(s) + 1),
      rx' = { ...rx, handlerOk: false, fenced: outcome != "ok" },
      env' = if (outcome == "ok") env else { ...env, uncertain: env.uncertain + 1 },
      prod' = prod, store' = store, cm' = cm, pipe' = pipe, branch' = branch, dest' = dest,
      claimed' = claimed, hist' = hist,
    }
  }

  // The fenced runner's owner reopens it from storage, which reloads the
  // committed ledger; the reaction keeps its input and delivers it again.
  val canReopenRunner = rx.on and rx.fenced
  action reopenRunner = all {
    canReopenRunner,
    rx' = { ...rx, fenced: false },
    prod' = prod, store' = store, cm' = cm, pipe' = pipe, branch' = branch, ledger' = ledger,
    dest' = dest, claimed' = claimed, env' = env, hist' = hist,
  }

  // Every operation is recorded: deliver returns, and the node acknowledges
  // the input as handled (a retained journal releases it).
  val canAcknowledge = and {
    reactionFree,
    rx.current > 0,
    not(rx.handlerOk),
    ledger.get(rx.current) == OPERATIONS,
  }
  action acknowledge = all {
    canAcknowledge,
    pipe' = if (RETAINED_PIPE) pipe.slice(1, pipe.length()) else pipe,
    rx' = { ...rx, current: 0 },
    claimed' = claimed.union(Set(rx.current)),
    prod' = prod, store' = store, cm' = cm, branch' = branch, ledger' = ledger, dest' = dest,
    env' = env, hist' = hist,
  }

  // An Accepted reaction's handler queues the input and returns. With
  // ACKNOWLEDGE_ACCEPTED the retained pipe takes that as handled.
  val canAcceptInput = COMPLETION == "Accepted" and rx.on and pipe.length() > 0
  action acceptInput = {
    val s = first(pipe)
    all {
      canAcceptInput,
      pipe' = pipe.slice(1, pipe.length()),
      rx' = { ...rx, queued: rx.queued.append(s) },
      claimed' = if (ACKNOWLEDGE_ACCEPTED) claimed.union(Set(s)) else claimed,
      prod' = prod, store' = store, cm' = cm, branch' = branch, ledger' = ledger, dest' = dest,
      env' = env, hist' = hist,
    }
  }

  // The Accepted reaction's own worker applies a queued input's operations.
  val canWork = rx.queued.length() > 0
  action work = {
    val s = first(rx.queued)
    all {
      canWork,
      dest' = 1.to(OPERATIONS).fold(dest, (d, i) => applyOperation(d, (s, i))),
      rx' = { ...rx, queued: rx.queued.slice(1, rx.queued.length()) },
      prod' = prod, store' = store, cm' = cm, pipe' = pipe, branch' = branch, ledger' = ledger,
      claimed' = claimed, env' = env, hist' = hist,
    }
  }

  // The Handled reaction stops, or fails, while the continuous model waits
  // for it to handle an output: the graph switches its edges off
  // (switch_subscriber). It keeps its unacknowledged input on its instance
  // lease, and its pipe keeps what it holds.
  val canStopReaction = and {
    env.reactionStops < MAX_REACTION_STOPS,
    COMPLETION == "Handled",
    rx.on,
    isAwaiting(cm.phase),
  }
  action stopReaction = all {
    canStopReaction,
    rx' = { ...rx, on: false },
    env' = { ...env, reactionStops: env.reactionStops + 1 },
    prod' = prod, store' = store, cm' = cm, pipe' = pipe, branch' = branch, ledger' = ledger,
    dest' = dest, claimed' = claimed, hist' = hist,
  }

  // The reaction starts again in the same process: its edges switch on and
  // it delivers its unacknowledged input first.
  val canStartReaction = not(rx.on)
  action startReaction = all {
    canStartReaction,
    rx' = { ...rx, on: true },
    prod' = prod, store' = store, cm' = cm, pipe' = pipe, branch' = branch, ledger' = ledger,
    dest' = dest, claimed' = claimed, env' = env, hist' = hist,
  }

  // ---------------------------------------------------------------------
  // FailureMode::ProcessRestart
  // ---------------------------------------------------------------------

  // Volatile state is lost; durable state is kept. A volatile admission loses
  // the producer's history. The producer reads again from its port view's
  // saved confirmation, or from where it released its history. The
  // continuous model starts from its storage and refuses a pending-publication
  // marker; the graph's per-port record starts empty.
  val canRestart = env.restarts < MAX_RESTARTS
  action restart = {
    val held = if (DURABLE_ADMISSION) prod.released else INPUTS
    val lost = not(DURABLE_ADMISSION) and INPUTS > imax(prod.released, store.input)
    val resume = if (PORT_VIEW) imax(prod.viewConfirmed, held) else held
    val outputs = store.outbox.length()
    val unfinished = not(ATOMIC_PUBLICATION) and store.applied.length() > outputs
    all {
      canRestart,
      prod' = { released: held, viewConfirmed: prod.viewConfirmed, sent: resume, taken: resume },
      cm' = {
        phase: if (store.marker) Failed else Idle,
        input: store.input,
        outputs: outputs,
        confirmed: store.confirmed,
        emitted: outputs,
        portLast: 0,
        unresolved: false,
      },
      pipe' = if (RETAINED_PIPE) pipe else List(),
      rx' = {
        on: true, current: 0, handlerOk: false, fenced: false, refused: false, queued: List(),
      },
      env' = { ...env, restarts: env.restarts + 1 },
      hist' = { ...hist,
        admissionLost: hist.admissionLost or lost,
        servedUnfinished: hist.servedUnfinished or (unfinished and not(store.marker)),
        retainedAtRestart: hist.retainedAtRestart or store.input < INPUTS,
      },
      store' = store, branch' = branch, ledger' = ledger, dest' = dest, claimed' = claimed,
    }
  }

  action progress = any {
    send,
    confirmView,
    take,
    publish,
    sendToReaction,
    sendToBranch,
    finishWaiting,
    complete,
    replayPending,
    reconstruct,
    reactionTake,
    handle,
    save,
    reopenRunner,
    acknowledge,
    acceptInput,
    work,
    startReaction,
  }

  action step = any { progress, restart, stopReaction }

  // ---------------------------------------------------------------------
  // Properties
  // ---------------------------------------------------------------------

  // Nothing more happens without another failure.
  val quiescent = not(or {
    canSend, canConfirmView, canTake, canPublish, canSendToReaction, canSendToBranch,
    canFinishWaiting, canComplete, canReplay, canReconstruct, canReactionTake, canHandle,
    canSave, canReopenRunner, canAcknowledge, canAcceptInput, canWork, canStartReaction,
  })

  // Every change was processed once and its output took effect at the
  // destination and reached the second branch.
  val delivered = and {
    store.applied == range(1, INPUTS + 1),
    store.outbox == range(1, INPUTS + 1),
    1.to(INPUTS).forall(s => effectsDone(s) and branch.contains(s)),
  }

  // Exactly once ("Query indexes and committed input checkpoint" in the
  // recovery chain's table; "Mutation integrity follows the admitted ordering
  // policy"): the continuous model's committed state reflects input changes
  // 1 to n once each and in order, n being its committed input progress.
  val exactlyOnce = store.applied == range(1, store.input + 1)

  // Producer port views: the producer releases history only up to its port
  // view's confirmation, which never passes what the continuous model
  // committed (saved before it is published; ComponentRecovery::replay_until
  // states the same for retention).
  val historyHeldUntilCommitted = and {
    prod.released <= store.input,
    PORT_VIEW implies (prod.released <= prod.viewConfirmed and prod.viewConfirmed <= store.input),
  }

  // RecoveryGuarantee::Acceptance: "Success returned to an upstream producer
  // protects the accepted input": no restart loses a change the producer
  // accepted and still holds.
  val acceptance = not(hist.admissionLost)

  // RecoveryGuarantee::Replay, to the continuous model's boundary: every
  // accepted change was committed by the continuous model or is still in the
  // producer's history, ahead of the committed progress, to be read again.
  val replayToModel = and {
    cm.phase != Failed,
    1.to(INPUTS).forall(p => has(store.applied, p) or (p > store.input and p > prod.released)),
  }

  // An output reached the reaction's boundary or can reach it again: its
  // effects took place, the continuous model holds it unconfirmed and will
  // replay it, or the reaction's durable journal holds it.
  def outputReachesReaction(s: int): bool = or {
    effectsDone(s),
    s > store.confirmed and cm.phase != Failed,
    RETAINED_PIPE and has(pipe, s),
  }

  // RecoveryGuarantee::Replay, to the reaction's boundary ("Accepted input can
  // reach the selected boundary again after interruption"): every accepted
  // change reaches the continuous model again, or was committed with an
  // output that reaches the reaction again.
  val replay = and {
    cm.phase != Failed,
    1.to(INPUTS).forall(p =>
      if (has(store.applied, p))
        store.outbox.indices().exists(k => store.outbox[k] == p and outputReachesReaction(k + 1))
      else p > store.input and p > prod.released
    ),
  }

  // RecoveryGuarantee::CommittedProcessing ("Participating state, input
  // progress and output commit together"): in the continuous model's storage,
  // every input its state applied has its saved output, and its input
  // progress is the last one applied.
  val committedProcessing = and {
    store.outbox == store.applied,
    store.input
      == (if (store.applied.length() == 0) 0 else store.applied[store.applied.length() - 1]),
  }

  // RecoveryGuarantee::Publication ("Committed output reaches recoverable
  // storage before its owner releases it"): an output delivery_completed
  // confirmed is in the second branch's journal, and took effect at the
  // destination or is in the reaction's durable journal.
  val publication = 1.to(store.confirmed).forall(s =>
    branch.contains(s) and (effectsDone(s) or (RETAINED_PIPE and has(pipe, s))))

  // RecoveryGuarantee::ExternalEffects ("A destination-specific contract
  // prevents duplicate committed effects"): no operation takes effect twice.
  val externalEffects = not(dest.twice)

  // No silent gap ("Queue acceptance, processing and effects are separate"):
  // when nothing more can happen, every change was processed once and every
  // output took effect and reached every branch.
  val quiescentDelivered = quiescent implies delivered

  // "Every output stream has one producer and increasing transport emission
  // sequences" (validate_emissions; StartContext::output_sequence_floors,
  // 450e67e52): every emission the continuous model offers is numbered above
  // the last its port carried in this process, across reconstructions, so the
  // graph never refuses one.
  val numberingIncreases = not(hist.numberingRefused)

  // DeliveryRunner ("Subscriber completion closes a different boundary"): an
  // operation takes effect only after every earlier operation of its input;
  // if B fails, C does not run.
  val operationsInOrder = dest.applied.forall(op =>
    1.to(op._2 - 1).forall(j => dest.applied.contains((op._1, j))))

  // DeliveryRunner: the reaction acknowledges an input, so its upstream
  // releases it, only once every operation of the input is recorded complete.
  val acknowledgedAfterAllOperations = claimed.forall(s => ledger.get(s) == OPERATIONS)

  // DeliveryRunner: on retry, confirmed operations stay confirmed; every
  // operation the ledger records complete took effect.
  val confirmedStayConfirmed = 1.to(INPUTS).forall(s =>
    1.to(ledger.get(s)).forall(i => dest.applied.contains((s, i))))

  // "A state store must prove a usable transaction boundary": after an
  // uncertain commit the continuous model does no work until reconstruction
  // or a restart resolves the uncertainty.
  val fencing = not(hist.workWhileFenced)

  // DeliveryRunner and stable operation IDs: an operation ID reaches the
  // destination again only after a failure: a handler failure after its
  // effect, an uncertain completion commit or a process restart.
  val repeatsNeedAFailure =
    dest.repeated implies (env.restarts > 0 or env.uncertain > 0 or env.failures > 0)

  // ReactionCompletion and validate_reaction_completion: the graph
  // acknowledges an input as handled only when its effects took place; a
  // reaction that declares Accepted is never taken as Handled, and a retained
  // pipe does not upgrade it.
  val handledOnlyWhenHandled = claimed.forall(s => effectsDone(s))

  // Explicit non-atomic publication "marks pending publication and refuses
  // unfinished state on recovery rather than presenting a stale answer as
  // current".
  val unfinishedStateRefused = not(hist.servedUnfinished)

  // ---------------------------------------------------------------------
  // assess (engine/recovery.rs) on this chain, for a RecoveryRequirement with
  // RecoveryScope::Failure(FailureMode::ProcessRestart). Each value is true
  // when assess reports no issue.
  // - The producer has no input: its admission must survive the scope
  //   (UnknownAdmission, StorageSurvival). That is all Acceptance checks.
  // - Otherwise the producer protects its in-memory edge only through its own
  //   port view and a subscriber with atomic committed progress
  //   (MissingReplayBoundary).
  // - The continuous model must declare atomic processing on storage that
  //   survives (UnknownProcessing, StorageSurvival); explicit non-atomic
  //   publication is not atomic processing. Its handoff protects only a
  //   durable outgoing pipe, so the edge to the reaction must be the retained
  //   journal (MissingReplayBoundary), and Publication at the continuous model
  //   needs every outgoing edge durable (MissingPublication).
  // - A reaction without atomic processing must declare Handled
  //   (UnhandledAcceptance). ExternalEffects is refused for every subscriber
  //   (MissingExternalEffectContract).
  // ---------------------------------------------------------------------

  pure val assessAcceptance = DURABLE_ADMISSION
  pure val assessReplayToModel = DURABLE_ADMISSION and PORT_VIEW and ATOMIC_PUBLICATION
  pure val assessReplayToReaction =
    assessReplayToModel and RETAINED_PIPE and COMPLETION == "Handled"
  pure val assessCommittedProcessing = assessReplayToModel
  pure val assessPublication = assessReplayToModel and RETAINED_PIPE
  pure val assessExternalEffects = false

  // assess is sound: every guarantee it accepts for this chain holds.
  val assessSound = and {
    assessAcceptance implies acceptance,
    assessReplayToModel implies replayToModel,
    assessReplayToReaction implies replay,
    assessCommittedProcessing implies committedProcessing,
    assessPublication implies publication,
    assessExternalEffects implies externalEffects,
  }

  // Liveness: with progress weakly fair, every change is eventually
  // delivered.
  temporal eventuallyDelivered = weakFair(progress, vars) implies eventually(delivered)

  // ---------------------------------------------------------------------
  // Witnesses: each states the absence of a situation, and is expected to be
  // violated.
  // ---------------------------------------------------------------------

  // Every disruption the instance allows happened, and every change was still
  // delivered.
  val witnessNoRecoveryAfterDisruption = not(and {
    env.restarts == MAX_RESTARTS,
    env.uncertain == MAX_UNCERTAIN,
    env.failures == MAX_HANDLER_FAILURES,
    env.reactionStops == MAX_REACTION_STOPS,
    delivered,
  })
  // A restart happened while the producer held an uncommitted change, which
  // was committed later.
  val witnessNoRestartWithHeldInput = not(hist.retainedAtRestart and store.input == INPUTS)
  // The producer sent a change again that the continuous model had committed,
  // and its input progress dropped it.
  val witnessNoRepeatDropped = not(hist.droppedRepeat)
  // The continuous model replayed saved output.
  val witnessNoReplay = not(hist.replayed)
  // An uncertain commit fenced the continuous model, which was reconstructed.
  val witnessNoReconstruction = not(hist.reconstructed)
  // The graph's floor raised a reconstructed model's numbering.
  val witnessNoFloorUsed = not(hist.floorUsed)
  // An operation ID reached the destination again.
  val witnessNoRepeatAtDestination = not(dest.repeated)
  // An operation after an input's first failed, and every input was later
  // completed.
  val witnessNoMidBatchRetry = not(and {
    hist.failedMidBatch,
    1.to(INPUTS).forall(s => ledger.get(s) == OPERATIONS),
  })
  // The graph acknowledged an input as handled.
  val witnessNothingAcknowledged = claimed == Set()
  // The continuous model failed explicitly.
  val witnessNoExplicitFailure = cm.phase != Failed
  // The Accepted reaction's handler returned while the input's effects had
  // not taken place.
  val witnessNoQueuedWork = rx.queued.length() == 0
}

// ---------------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------------

// The current design: a Handled reaction's exactly-once input over a lossless
// in-memory pipe, which the continuous model confirms on handling, with a
// process restart, an uncertain commit and a failed operation.
// Witnesses: witnessNoRecoveryAfterDisruption for exactlyOnce,
// committedProcessing, replay, quiescentDelivered, eventuallyDelivered and
// assessSound; witnessNoRestartWithHeldInput for acceptance and
// replayToModel; witnessNoRepeatDropped for historyHeldUntilCommitted;
// witnessNoReplay for publication; witnessNoReconstruction for fencing;
// witnessNoFloorUsed for numberingIncreases; witnessNoRepeatAtDestination for
// externalEffects and repeatsNeedAFailure; witnessNoMidBatchRetry for the
// DeliveryRunner properties; witnessNothingAcknowledged for
// handledOnlyWhenHandled.
// check: current_volatile_pipe invariant exactlyOnce holds
// check: current_volatile_pipe invariant historyHeldUntilCommitted holds
// check: current_volatile_pipe invariant acceptance holds
// check: current_volatile_pipe invariant replayToModel holds
// check: current_volatile_pipe invariant replay holds
// check: current_volatile_pipe invariant committedProcessing holds
// check: current_volatile_pipe invariant publication holds
// check: current_volatile_pipe invariant externalEffects holds
// check: current_volatile_pipe invariant quiescentDelivered holds
// check: current_volatile_pipe invariant numberingIncreases holds
// check: current_volatile_pipe invariant operationsInOrder holds
// check: current_volatile_pipe invariant acknowledgedAfterAllOperations holds
// check: current_volatile_pipe invariant confirmedStayConfirmed holds
// check: current_volatile_pipe invariant repeatsNeedAFailure holds
// check: current_volatile_pipe invariant fencing holds
// check: current_volatile_pipe invariant handledOnlyWhenHandled holds
// check: current_volatile_pipe invariant assessSound holds
// check: current_volatile_pipe temporal eventuallyDelivered holds
// check: current_volatile_pipe invariant witnessNoRecoveryAfterDisruption violated -- witness
// check: current_volatile_pipe invariant witnessNoRestartWithHeldInput violated -- witness
// check: current_volatile_pipe invariant witnessNoRepeatDropped violated -- witness
// check: current_volatile_pipe invariant witnessNoReplay violated -- witness
// check: current_volatile_pipe invariant witnessNoReconstruction violated -- witness
// check: current_volatile_pipe invariant witnessNoFloorUsed violated -- witness
// check: current_volatile_pipe invariant witnessNoRepeatAtDestination violated -- witness
// check: current_volatile_pipe invariant witnessNoMidBatchRetry violated -- witness
// check: current_volatile_pipe invariant witnessNothingAcknowledged violated -- witness
module current_volatile_pipe {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 2, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 1, MAX_HANDLER_FAILURES = 1, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// The current design with a durable retained journal into the reaction, the
// configuration for which assess accepts Replay at the reaction and
// Publication at the continuous model, with a process restart and an
// uncertain commit (failed operations are covered above). Witnesses as above.
// check: current_retained_pipe invariant exactlyOnce holds
// check: current_retained_pipe invariant historyHeldUntilCommitted holds
// check: current_retained_pipe invariant replay holds
// check: current_retained_pipe invariant committedProcessing holds
// check: current_retained_pipe invariant publication holds
// check: current_retained_pipe invariant externalEffects holds
// check: current_retained_pipe invariant quiescentDelivered holds
// check: current_retained_pipe invariant numberingIncreases holds
// check: current_retained_pipe invariant acknowledgedAfterAllOperations holds
// check: current_retained_pipe invariant repeatsNeedAFailure holds
// check: current_retained_pipe invariant fencing holds
// check: current_retained_pipe invariant handledOnlyWhenHandled holds
// check: current_retained_pipe invariant assessSound holds
// check: current_retained_pipe invariant witnessNoRecoveryAfterDisruption violated -- witness
// check: current_retained_pipe invariant witnessNoRepeatDropped violated -- witness
// check: current_retained_pipe invariant witnessNoReplay violated -- witness
// check: current_retained_pipe invariant witnessNoReconstruction violated -- witness
// check: current_retained_pipe invariant witnessNoFloorUsed violated -- witness
// check: current_retained_pipe invariant witnessNoRepeatAtDestination violated -- witness
// check: current_retained_pipe invariant witnessNothingAcknowledged violated -- witness
module current_retained_pipe {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 2, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 1, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = true, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// One input of three operations, A, B and C: if B fails, C does not run and
// the input is not acknowledged; on retry, A stays confirmed.
// check: current_operation_batch invariant operationsInOrder holds
// check: current_operation_batch invariant acknowledgedAfterAllOperations holds
// check: current_operation_batch invariant confirmedStayConfirmed holds
// check: current_operation_batch invariant externalEffects holds
// check: current_operation_batch invariant witnessNoMidBatchRetry violated -- witness
module current_operation_batch {
  import recovery_chain(
    INPUTS = 1, OPERATIONS = 3, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 1, MAX_HANDLER_FAILURES = 1, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// Before 64daa4cd4fe10fd3be176597a927a48db4c5750b the continuous model confirmed an output to the reaction's
// exactly-once input once the in-memory pipe accepted it, so a restart could
// strand an output the reaction had not completed (CW-170, bounded pipe).
// check: before_confirm_on_handling invariant publication violated -- fixed by 64daa4cd4fe10fd3be176597a927a48db4c5750b (CW-170, bounded pipe)
// check: before_confirm_on_handling invariant replay violated -- fixed by 64daa4cd4fe10fd3be176597a927a48db4c5750b (CW-170, bounded pipe)
// check: before_confirm_on_handling invariant quiescentDelivered violated -- fixed by 64daa4cd4fe10fd3be176597a927a48db4c5750b (CW-170, bounded pipe)
module before_confirm_on_handling {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 2, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = false, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// Before 450e67e52 START carried no sequence floors: a reconstructed
// continuous model that numbered its emissions from its saved outputs reused
// a sequence its port had carried after a replay, and the graph failed it.
// check: before_sequence_floors invariant numberingIncreases violated -- fixed by 450e67e52
// check: before_sequence_floors invariant quiescentDelivered violated -- fixed by 450e67e52
module before_sequence_floors {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 1, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = false, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// Before 6f5fa194f an owner whose commit failed uncertainly went on with its
// in-memory state, as if the commit had rolled back.
// check: before_fencing invariant fencing violated -- fixed by 6f5fa194f
// check: before_fencing invariant exactlyOnce violated -- fixed by 6f5fa194f
// check: before_fencing invariant committedProcessing violated -- fixed by 6f5fa194f
module before_fencing {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 0,
    MAX_UNCERTAIN = 1, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = false,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// Explicit non-atomic publication with the pending-publication marker: an
// interrupted publication is refused on recovery rather than served as
// current. It keeps neither CommittedProcessing nor Replay, which assess
// refuses for processing that is not atomic.
// check: non_atomic_with_marker invariant unfinishedStateRefused holds
// check: non_atomic_with_marker invariant exactlyOnce holds
// check: non_atomic_with_marker invariant externalEffects holds
// check: non_atomic_with_marker invariant committedProcessing violated -- assess refuses CommittedProcessing for non-atomic processing (NonAtomicProcessing)
// check: non_atomic_with_marker invariant replay violated -- assess refuses Replay for non-atomic processing (UnknownProcessing)
// check: non_atomic_with_marker invariant witnessNoExplicitFailure violated -- witness
// check: non_atomic_with_marker invariant witnessNoRecoveryAfterDisruption violated -- witness
module non_atomic_with_marker {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 1, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = false, PENDING_MARKER = true, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// Explicit non-atomic publication without the marker: a restart between the
// two writes reopens the state as current, and the output is lost without an
// error. The marker exists to refuse this; c08816517 staged query output in
// the commit.
// check: non_atomic_without_marker invariant unfinishedStateRefused violated -- the pending-publication marker exists to refuse this (c08816517 staged query output atomically)
// check: non_atomic_without_marker invariant quiescentDelivered violated -- the pending-publication marker exists to refuse this (c08816517 staged query output atomically)
module non_atomic_without_marker {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = false, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// A producer without its own port view releases a change once its edge
// accepted it, and after a restart reads on from there.
// check: without_port_view invariant historyHeldUntilCommitted violated -- assess refuses Replay without the producer's port view (MissingReplayBoundary)
// check: without_port_view invariant replay violated -- assess refuses Replay without the producer's port view (MissingReplayBoundary)
// check: without_port_view invariant exactlyOnce violated -- assess refuses Replay without the producer's port view (MissingReplayBoundary)
module without_port_view {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = false,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// A producer whose admission does not survive a process restart.
// check: volatile_admission invariant acceptance violated -- assess refuses every guarantee for volatile admission (StorageSurvival)
module volatile_admission {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = false, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// A reaction that declares Accepted, over a lossless in-memory pipe: the
// graph never takes it as Handled, and nothing replays what it only queued.
// check: accepted_reaction invariant handledOnlyWhenHandled holds
// check: accepted_reaction invariant exactlyOnce holds
// check: accepted_reaction invariant witnessNoQueuedWork violated -- witness
// check: accepted_reaction invariant witnessNoRecoveryAfterDisruption violated -- witness
// check: accepted_reaction invariant replay violated -- assess refuses Replay at an Accepted reaction (UnhandledAcceptance)
module accepted_reaction {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Accepted", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// An Accepted reaction on a retained pipe whose acknowledgement completes as
// handled when the handler returns: the upgrade DrasiLib refuses.
// check: accepted_reaction_retained_pipe invariant handledOnlyWhenHandled violated -- DrasiLib refuses this edge (validate_reaction_completion: InsufficientReactionCompletion)
// check: accepted_reaction_retained_pipe invariant replay violated -- DrasiLib refuses this edge (validate_reaction_completion: InsufficientReactionCompletion)
module accepted_reaction_retained_pipe {
  import recovery_chain(
    INPUTS = 2, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 0,
    COMPLETION = "Accepted", RETAINED_PIPE = true, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = true
  ).*
}

// A destination that does not deduplicate by operation ID.
// check: destination_without_dedup invariant externalEffects violated -- assess refuses ExternalEffects for every subscriber (MissingExternalEffectContract)
module destination_without_dedup {
  import recovery_chain(
    INPUTS = 1, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 1, MAX_REACTION_STOPS = 0,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = false,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// The current design, with the reaction stopped or failed while the
// continuous model waits for it to handle an output. The wait ends when the
// reaction's edge switches off, and the continuous model confirms an output
// that only the reaction's in-memory pipe or instance lease holds. A process
// restart before the reaction handles it loses it: nothing replays it.
// check: reaction_stopped_while_awaited invariant quiescentDelivered violated -- CW-196: the handling wait ends when the reaction's edge switches off, so a restart loses the output it confirmed
// check: reaction_stopped_while_awaited invariant replay violated -- CW-196: the handling wait ends when the reaction's edge switches off, so a restart loses the output it confirmed
// check: reaction_stopped_while_awaited temporal eventuallyDelivered violated -- CW-196: the handling wait ends when the reaction's edge switches off, so a restart loses the output it confirmed
module reaction_stopped_while_awaited {
  import recovery_chain(
    INPUTS = 1, OPERATIONS = 1, MAX_RESTARTS = 1,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 1,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}

// Without a process restart, the reaction handles that output when it starts
// again.
// check: reaction_stopped_without_restart invariant quiescentDelivered holds
// check: reaction_stopped_without_restart invariant exactlyOnce holds
// check: reaction_stopped_without_restart invariant witnessNoRecoveryAfterDisruption violated -- witness
module reaction_stopped_without_restart {
  import recovery_chain(
    INPUTS = 1, OPERATIONS = 1, MAX_RESTARTS = 0,
    MAX_UNCERTAIN = 0, MAX_HANDLER_FAILURES = 0, MAX_REACTION_STOPS = 1,
    COMPLETION = "Handled", RETAINED_PIPE = false, DURABLE_ADMISSION = true, PORT_VIEW = true,
    ATOMIC_PUBLICATION = true, PENDING_MARKER = false, DESTINATION_DEDUP = true,
    CONFIRM_ON_HANDLING = true, SEQUENCE_FLOORS = true, FENCING = true,
    ACKNOWLEDGE_ACCEPTED = false
  ).*
}
