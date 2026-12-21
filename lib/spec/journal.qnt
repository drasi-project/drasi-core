// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// What this model covers
//
// A durable QoS multicast journal (QosChannel): one producer appends each
// entry once, and every subscriber reads the journal from its own cursor.
//
// - Retention: lossless (Backpressure) retention within a bounded capacity.
//   An append drops the oldest entries only when every subscriber that is
//   not retired has acknowledged them; otherwise the producer waits, or a
//   source admission is refused (CapacityExhausted). Retention is planned
//   from the journal's metadata (State::retain_from).
// - Subscribers: a cursor is created from the edge's SubscriptionStart
//   under the channel state lock, so the cut is exact against concurrent
//   appends. A subscriber reads one entry at a time and its
//   acknowledgement moves its cursor. Disconnection keeps the cursor and
//   its backlog; only retire releases the obligation. Subscribing again
//   after retire starts fresh from the new start. A subscriber rebuilt from
//   its inputs is rewound to the oldest retained entry and reads again.
// - Source admission: a client session submits consecutive sequences; the
//   journal records each receipt with the append. A retry returns the
//   saved receipt instead of appending again, a full journal refuses the
//   submission, and an uncertain commit fences the journal until it is
//   reconstructed and the client resolves the outcome.
// - Shared storage: appends, acknowledgements and page refills of a
//   journal in a storage group take the group transaction gate, then the
//   channel state lock; a producer reserves capacity before the gate.
//
// DrasiLib symbols and files it describes
//
// - lib/src/graph/pipe/qos.rs: Cursor (position, retired), Metadata (head,
//   cursors), State (oldest, retained, entries as a page cache),
//   State::subscribed, State::capacity_removal, State::retain_from,
//   State::append_committed.
// - lib/src/graph/pipe/qos/publish.rs: QosChannel::publish_bound (waits
//   while retain_from reports CapacityExhausted).
// - lib/src/graph/pipe/qos/subscriptions.rs: QosChannel::subscribe,
//   QosChannel::retire (only after disconnect), QosChannel::bind,
//   QosChannel::rewind.
// - lib/src/graph/pipe/qos/config.rs: SubscriptionStart (Earliest, Latest,
//   After), QosPipeConfig (PipeProvider::subscribe).
// - lib/src/graph/pipe/qos/endpoint.rs: Endpoint::complete (the next
//   position only), Receiver::receive (one pending delivery,
//   Binding.pending), Ack and its Drop (never an acknowledgement),
//   PipeControl::cancel of an endpoint (a disconnect).
// - lib/src/graph/pipe/qos/channel.rs: QosChannel::cache_after (a page
//   from storage), QosChannel::refill_shared_delivery, QosChannel::check
//   (a fenced journal), QosChannel::persist.
// - lib/src/graph/pipe/qos/admission.rs: AdmissionState, QosChannel::admit
//   (admit_locked: the receipt window, AdmissionRejection::PayloadConflict,
//   ReceiptExpired and Sequence, PipeError::CapacityExhausted, at least one
//   subscriber obligation), AdmissionReceipt.
// - lib/src/graph/pipe/qos/shared.rs: QosChannel::reserve_for,
//   SharedMutation::prepare and committed (append and complete),
//   QosChannel::publish_shared, QosChannel::complete_shared.
// - lib/src/graph/pipe/shared_storage.rs: SharedStorageGroup, whose
//   drasi-core TransactionGroup is the group transaction gate.
//
// What it abstracts away
//
// - An entry is its producer sequence (or admitted client sequence) and a
//   digest of its content. Codecs, execution contexts, incarnations,
//   producer markers, observations and byte budgets are omitted.
// - The journal's storage is an abstract store that declares durable
//   commits: a commit is one atomic step, and an uncertain commit
//   (PipeError::AcceptanceUnknown) either happened or not, and fences the
//   journal until it is reconstructed from what was committed.
//   Reconstructing invalidates every pending delivery.
// - A subscriber is an abstract reader: it receives, handles and
//   acknowledges, or fails its handling (HandlingOutcome::Failed), which
//   leaves the entry to be delivered again. Batch leases (receive_batch),
//   lossy retention (PruneOldest) and gap skipping are omitted. A rewind
//   happens only while nothing is pending, as the controller rewinds before
//   the subscriber reads.
// - The graph producer's replay of unconfirmed output after a restart
//   (publish_bound's retry recognition and output replay receipts) and
//   output destination bindings are omitted; only source admission's retry
//   is modelled.
// - Locks are modelled only for a journal in a storage group
//   (SHARED_STORAGE), with one subscriber: an operation holding its first
//   lock is a separate step; taking the second lock, doing the work and
//   releasing both is one step. Membership changes are not modelled in a
//   storage group. Otherwise each operation is atomic under the channel
//   state lock, as the code runs it.
//
// Bounds: up to two subscribers, CAPACITY 1 to 3, 2 to 4 appends, a
// receipt window of 1, page size 1, at most MEMBERSHIP_BUDGET membership
// changes, rewinds and failed handlings; see the instances.

module journal {
  // Subscribers, one per edge.
  const SUBSCRIBERS: Set[str]
  // Subscribers whose edge is added later: they have no cursor until they
  // subscribe.
  const LATE_SUBSCRIBERS: Set[str]
  // QosChannelDefinition::capacity, with RetentionPolicy::Backpressure.
  const CAPACITY: int
  // Entries the producer appends, or client sequences a session submits.
  const APPENDS: int
  // Appends come from a client session through source admission, instead
  // of the graph producer's publish.
  const ADMISSION: bool
  // AdmissionOptions::receipts_per_producer.
  const RECEIPTS: int
  // Page limit of the payload cache (OutboxPageLimits); 0 means none.
  const PAGE: int
  // Before 70960b957 a shared journal planned its trim from the page cache
  // instead of the journal's metadata.
  const PLAN_FROM_CACHED_PAGE: bool
  // Subscribes, disconnects, retires, rewinds and failed handlings the
  // environment may perform.
  const MEMBERSHIP_BUDGET: int
  // A commit may be uncertain (a transaction that requires recovery).
  const UNCERTAIN_COMMITS: bool
  // The journal is in a storage group: model the group transaction gate
  // and the channel state lock. Requires one subscriber.
  const SHARED_STORAGE: bool
  // A page refill takes the channel state, then the gate: the reverse of
  // the order the maintainers guide requires.
  const REFILL_STATE_THEN_GATE: bool
  // The producer takes the gate before waiting for capacity, instead of
  // reserving capacity first (QosChannel::reserve_for).
  const WAIT_FOR_CAPACITY_UNDER_GATE: bool

  type CursorState = NoCursor | Active | Retired
  type SubscriptionStart = Earliest | Latest | After(int)
  // A worker of a journal in a storage group: idle, holding a capacity
  // reservation, or holding its first lock.
  type Phase = Idle | Reserved | Holding
  // Why admit refuses a submission without appending: a full journal
  // (PipeError::CapacityExhausted), an AdmissionRejection (PayloadConflict,
  // ReceiptExpired, Sequence), or no subscriber obligation.
  type Refusal = CapacityExhausted | PayloadConflict | ReceiptExpired | Sequence | NoSubscriberObligation
  // The answer to the client's last submission: a receipt for a new
  // append, the saved receipt of a retry, an uncertain commit, or a refusal.
  type Answer = NoSubmission | NewReceipt | SavedReceipt | AcceptanceUnknown | Refused(Refusal)

  type Cursor = {
    state: CursorState,
    // The last acknowledged position (Cursor.position).
    position: int,
    // The edge's endpoint is bound; false while disconnected.
    bound: bool,
    // The delivered, unacknowledged position (Binding.pending); 0 when none.
    pending: int,
    // The position the current subscription started after.
    cut: int,
    // Positions acknowledged in the current subscription.
    handled: List[int],
    // The position it held when it was last retired; -1 if never.
    retiredAt: int,
    // It was rewound in its current subscription.
    rewound: bool,
  }

  type Entry = { sequence: int, digest: int }

  type Journal = {
    head: int,
    // The oldest retained position (State.oldest); 0 before the first append.
    oldest: int,
    // Storage holds no position at or below this one (append_and_trim).
    trimmed: int,
    // The entry appended at each position: log[p - 1].
    log: List[Entry],
    // An uncertain commit fenced the journal (QosChannel::check fails).
    fenced: bool,
  }

  type Receipt = { sequence: int, position: int, digest: int }

  type Admission = {
    // The session's last admitted sequence (Producer.head).
    head: int,
    // The receipt window, oldest first.
    receipts: List[Receipt],
    // Receipts returned to the client: (sequence, position).
    answers: Set[(int, int)],
    last: Answer,
    // Sequences whose commit was uncertain, and whether it was written.
    uncertain: Set[(int, bool)],
  }

  type Workers = { producer: Phase, reader: Phase, acker: Phase }

  var journal: Journal
  var cursors: str -> Cursor
  // Positions in the payload page cache (State.entries with page limits).
  var cache: List[int]
  // The graph producer's next sequence.
  var nextSequence: int
  var admission: Admission
  var workers: Workers
  var budget: int

  pure def max(a: int, b: int): int = if (a > b) a else b
  pure def min(a: int, b: int): int = if (a < b) a else b
  pure def has(l: List[int], x: int): bool = l.indices().exists(i => l[i] == x)
  pure def lastN(l: List[Receipt], n: int): List[Receipt] =
    if (l.length() > n) l.slice(l.length() - n, l.length()) else l
  pure val STARTS: Set[SubscriptionStart] =
    Set(Earliest, Latest).union(0.to(APPENDS).map(p => After(p)))

  def cursor(s: str): Cursor = cursors.get(s)
  def active(s: str): bool = cursor(s).state == Active
  def activeSubscribers: Set[str] = SUBSCRIBERS.filter(s => active(s))
  def retainedCount: int = if (journal.oldest == 0) 0 else journal.head - journal.oldest + 1

  // State::retain_from from the journal's metadata: drop the fewest oldest
  // entries that keep the journal within capacity
  // (State::capacity_removal), refused (CapacityExhausted) when an active
  // cursor has not acknowledged the last of them. (permitted, retain_from)
  def metadataPlan: (bool, int) = {
    val remove = max(0, retainedCount - (CAPACITY - 1))
    if (remove == 0)
      (true, if (journal.oldest == 0) journal.head + 1 else journal.oldest)
    else {
      val from = journal.oldest + remove
      (activeSubscribers.forall(s => cursor(s).position >= from - 1), from)
    }
  }

  // The shared append before 70960b957: capacity from the slowest active
  // cursor, but the retained window from the cached page
  // (`entries.keys().next().unwrap_or(1)`, plus one when the page held
  // `capacity` entries).
  def cachedPagePlan: (bool, int) = {
    val completed = activeSubscribers.fold(journal.head, (low, s) => min(low, cursor(s).position))
    val floor = if (cache == List()) 1 else cache[0]
    (journal.head - completed < CAPACITY, if (cache.length() == CAPACITY) floor + 1 else floor)
  }

  def plan: (bool, int) = if (PLAN_FROM_CACHED_PAGE) cachedPagePlan else metadataPlan

  // State::append_committed: the entry at head + 1, storage keeps positions
  // from retain_from, and a cached page that starts below it is dropped.
  def appended(entry: Entry, from: int): Journal = {
    ...journal,
    head: journal.head + 1,
    oldest: from,
    trimmed: max(journal.trimmed, from - 1),
    log: journal.log.append(entry),
  }

  def cacheAfterAppend(from: int): List[int] =
    if (cache != List() and cache[0] < from) List() else cache

  // QosChannel::cache_after: the page after `after` read from storage.
  def page(after: int): List[int] =
    if (PAGE == 0) List() else range(after + 1, min(after + PAGE, journal.head) + 1)

  // Locks of a journal in a storage group.
  def gateHeld: bool =
    workers.producer == Holding or workers.acker == Holding
      or (workers.reader == Holding and not(REFILL_STATE_THEN_GATE))
  def stateHeld: bool = workers.reader == Holding and REFILL_STATE_THEN_GATE

  action init = all {
    journal' = { head: 0, oldest: 0, trimmed: 0, log: List(), fenced: false },
    cursors' = SUBSCRIBERS.mapBy(s => {
      state: if (LATE_SUBSCRIBERS.contains(s)) NoCursor else Active,
      position: 0, bound: not(LATE_SUBSCRIBERS.contains(s)), pending: 0, cut: 0,
      handled: List(), retiredAt: -1, rewound: false,
    }),
    cache' = List(),
    nextSequence' = 1,
    admission' = {
      head: 0, receipts: List(), answers: Set(), last: NoSubmission, uncertain: Set(),
    },
    workers' = { producer: Idle, reader: Idle, acker: Idle },
    budget' = MEMBERSHIP_BUDGET,
  }

  // ---------------------------------------------------------------------
  // The graph producer (publish_bound; publish_shared)

  // The producer waits for capacity.
  def producerHeldBack: bool = not(ADMISSION) and nextSequence <= APPENDS and not(plan._1)

  val publishEnabled =
    not(ADMISSION) and not(SHARED_STORAGE) and nextSequence <= APPENDS and not(journal.fenced) and plan._1

  action publish = all {
    publishEnabled,
    journal' = appended({ sequence: nextSequence, digest: 0 }, plan._2),
    cache' = cacheAfterAppend(plan._2),
    nextSequence' = nextSequence + 1,
    cursors' = cursors, admission' = admission, workers' = workers, budget' = budget,
  }

  // reserve_for: capacity is reserved under the channel state lock, before
  // the gate, so acknowledgements can release capacity meanwhile.
  val reserveEnabled =
    not(ADMISSION) and SHARED_STORAGE and not(WAIT_FOR_CAPACITY_UNDER_GATE) and workers.producer == Idle
      and nextSequence <= APPENDS and not(journal.fenced) and not(stateHeld) and plan._1

  action reserve = all {
    reserveEnabled,
    workers' = { ...workers, producer: Reserved },
    journal' = journal, cursors' = cursors, cache' = cache, nextSequence' = nextSequence, admission' = admission, budget' = budget,
  }

  val enterGateEnabled =
    not(ADMISSION) and SHARED_STORAGE and not(gateHeld) and nextSequence <= APPENDS
      and (if (WAIT_FOR_CAPACITY_UNDER_GATE) workers.producer == Idle else workers.producer == Reserved)

  action enterGate = all {
    enterGateEnabled,
    workers' = { ...workers, producer: Holding },
    journal' = journal, cursors' = cursors, cache' = cache, nextSequence' = nextSequence, admission' = admission, budget' = budget,
  }

  // SharedMutation::prepare and committed: under the gate, the channel
  // state, then the append.
  val publishSharedEnabled = workers.producer == Holding and not(stateHeld) and plan._1

  action publish_shared = all {
    publishSharedEnabled,
    journal' = appended({ sequence: nextSequence, digest: 0 }, plan._2),
    cache' = cacheAfterAppend(plan._2),
    nextSequence' = nextSequence + 1,
    workers' = { ...workers, producer: Idle },
    cursors' = cursors, admission' = admission, budget' = budget,
  }

  // ---------------------------------------------------------------------
  // Subscribers (Endpoint, Receiver::receive, Ack)

  // A bound subscriber with no pending delivery has an entry to read.
  def wants(s: str): bool =
    active(s) and cursor(s).bound and cursor(s).pending == 0 and cursor(s).position < journal.head
      and not(journal.fenced)
  // Its next entry is still in storage.
  def present(s: str): bool = cursor(s).position + 1 > journal.trimmed
  def cached(s: str): bool = PAGE == 0 or has(cache, cursor(s).position + 1)

  def delivered(s: str): str -> Cursor = cursors.set(s, { ...cursor(s), pending: cursor(s).position + 1 })

  // Receiver::receive: the entry after the cursor, read from the cache or
  // from a page loaded from storage (cache_after).
  def receiveEnabled(s: str): bool = not(SHARED_STORAGE) and wants(s) and present(s)

  action receive(s: str): bool = all {
    receiveEnabled(s),
    cursors' = delivered(s),
    cache' = if (cached(s)) cache else page(cursor(s).position),
    journal' = journal, nextSequence' = nextSequence, admission' = admission, workers' = workers, budget' = budget,
  }

  // In a storage group a cached entry is delivered under the channel state
  // lock alone.
  def receiveCachedEnabled(s: str): bool =
    SHARED_STORAGE and wants(s) and present(s) and cached(s) and not(stateHeld)

  action receiveCached(s: str): bool = all {
    receiveCachedEnabled(s),
    cursors' = delivered(s),
    journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers, budget' = budget,
  }

  // refill_shared_delivery takes the gate, then the channel state (the
  // receive path drops the state lock before it).
  def refillStartsEnabled(s: str): bool =
    SHARED_STORAGE and wants(s) and present(s) and not(cached(s)) and workers.reader == Idle
      and (if (REFILL_STATE_THEN_GATE) not(stateHeld) else not(gateHeld))

  action refillStarts(s: str): bool = all {
    refillStartsEnabled(s),
    workers' = { ...workers, reader: Holding },
    journal' = journal, cursors' = cursors, cache' = cache, nextSequence' = nextSequence, admission' = admission, budget' = budget,
  }

  // With both locks: load the page and deliver, if the entry is still wanted.
  val refillSharedEnabled =
    workers.reader == Holding and (if (REFILL_STATE_THEN_GATE) not(gateHeld) else not(stateHeld))

  action refill_shared_delivery(s: str): bool = {
    val still = wants(s) and present(s)
    all {
      refillSharedEnabled,
      cursors' = if (still) delivered(s) else cursors,
      cache' = if (still) page(cursor(s).position) else cache,
      workers' = { ...workers, reader: Idle },
      journal' = journal, nextSequence' = nextSequence, admission' = admission, budget' = budget,
    }
  }

  // Endpoint::complete: the delivery was handled; the cursor moves to it.
  def ackReady(s: str): bool = active(s) and cursor(s).bound and cursor(s).pending > 0 and not(journal.fenced)

  def acknowledged(s: str): str -> Cursor =
    cursors.set(s, {
      ...cursor(s), position: cursor(s).pending, pending: 0, handled: cursor(s).handled.append(cursor(s).pending),
    })

  def completeEnabled(s: str): bool = not(SHARED_STORAGE) and ackReady(s)

  action complete(s: str): bool = all {
    completeEnabled(s),
    cursors' = acknowledged(s),
    journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers, budget' = budget,
  }

  // complete_shared runs under the gate, then the channel state.
  def completeStartsEnabled(s: str): bool =
    SHARED_STORAGE and ackReady(s) and workers.acker == Idle and not(gateHeld)

  action completeStarts(s: str): bool = all {
    completeStartsEnabled(s),
    workers' = { ...workers, acker: Holding },
    journal' = journal, cursors' = cursors, cache' = cache, nextSequence' = nextSequence, admission' = admission, budget' = budget,
  }

  val completeSharedEnabled = workers.acker == Holding and not(stateHeld)

  action complete_shared(s: str): bool = all {
    completeSharedEnabled,
    cursors' = if (ackReady(s)) acknowledged(s) else cursors,
    workers' = { ...workers, acker: Idle },
    journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, budget' = budget,
  }

  // ---------------------------------------------------------------------
  // Membership (the environment)

  // QosChannel::subscribe: a subscriber without an unretired cursor gets
  // one from its edge's start, computed and persisted under the channel
  // state lock; an invalid start is refused. The edge then binds.
  action subscribe(s: str, start: SubscriptionStart): bool = {
    val floor = if (journal.oldest == 0) journal.head else journal.oldest - 1
    val position = match start {
      | Earliest => floor
      | Latest => journal.head
      | After(p) => p
    }
    all {
      not(SHARED_STORAGE),
      budget > 0,
      not(journal.fenced),
      not(active(s)),
      floor <= position,
      position <= journal.head,
      cursors' = cursors.set(s, {
        state: Active, position: position, bound: true, pending: 0, cut: position,
        handled: List(), retiredAt: cursor(s).retiredAt, rewound: false,
      }),
      budget' = budget - 1,
      journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers,
    }
  }

  // The endpoint is cancelled (the subscriber stops, restarts or its edge
  // rebinds): the cursor and its backlog stay; a pending delivery's Ack is
  // dropped, which is never an acknowledgement.
  action disconnect(s: str): bool = all {
    budget > 0,
    active(s),
    cursor(s).bound,
    cursors' = cursors.set(s, { ...cursor(s), bound: false, pending: 0 }),
    budget' = budget - 1,
    journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers,
  }

  // QosChannel::bind again for the existing cursor.
  action bind(s: str): bool = all {
    active(s),
    not(cursor(s).bound),
    not(journal.fenced),
    cursors' = cursors.set(s, { ...cursor(s), bound: true }),
    budget' = budget, journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers,
  }

  // QosChannel::retire, only for a disconnected subscriber.
  action retire(s: str): bool = all {
    not(SHARED_STORAGE),
    budget > 0,
    active(s),
    not(cursor(s).bound),
    not(journal.fenced),
    cursors' = cursors.set(s, { ...cursor(s), state: Retired, retiredAt: cursor(s).position }),
    budget' = budget - 1,
    journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers,
  }

  // QosChannel::rewind: a subscriber rebuilt from its inputs reads the
  // retained history again from the oldest retained entry, as a new
  // subscriber does. A shared journal cannot rewind one subscriber.
  action rewind(s: str): bool = {
    val floor = if (journal.oldest == 0) journal.head else journal.oldest - 1
    all {
      not(SHARED_STORAGE),
      budget > 0,
      not(journal.fenced),
      active(s),
      cursor(s).pending == 0,
      cursor(s).position > floor,
      cursors' = cursors.set(s, { ...cursor(s), position: floor, cut: floor, handled: List(), rewound: true }),
      budget' = budget - 1,
      journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers,
    }
  }

  // HandlingOutcome::Failed: the entry stays unacknowledged and is
  // delivered again.
  action failHandling(s: str): bool = all {
    budget > 0,
    cursor(s).pending > 0,
    cursors' = cursors.set(s, { ...cursor(s), pending: 0 }),
    budget' = budget - 1,
    journal' = journal, cache' = cache, nextSequence' = nextSequence, admission' = admission, workers' = workers,
  }

  // ---------------------------------------------------------------------
  // Source admission (the client is the environment)

  action refused(why: Refusal): bool = all {
    admission' = { ...admission, last: Refused(why) },
    journal' = journal, cursors' = cursors, cache' = cache, nextSequence' = nextSequence, workers' = workers, budget' = budget,
  }

  // The commit of input, receipt and subscriber obligations in one
  // transaction.
  action committed(q: int, digest: int, from: int): bool = {
    val position = journal.head + 1
    all {
      journal' = appended({ sequence: q, digest: digest }, from),
      cache' = cacheAfterAppend(from),
      admission' = {
        ...admission,
        head: q,
        receipts: lastN(admission.receipts.append({ sequence: q, position: position, digest: digest }), RECEIPTS),
        answers: admission.answers.union(Set((q, position))),
        last: NewReceipt,
      },
      cursors' = cursors, nextSequence' = nextSequence, workers' = workers, budget' = budget,
    }
  }

  // An uncertain commit: written or not, the client gets AcceptanceUnknown
  // and the journal is fenced.
  action uncertainCommit(q: int, digest: int, from: int, written: bool): bool = {
    val position = journal.head + 1
    all {
      journal' =
        if (written) { ...appended({ sequence: q, digest: digest }, from), fenced: true }
        else { ...journal, fenced: true },
      cache' = if (written) cacheAfterAppend(from) else cache,
      admission' =
        if (written) {
          ...admission,
          head: q,
          receipts: lastN(admission.receipts.append({ sequence: q, position: position, digest: digest }), RECEIPTS),
          last: AcceptanceUnknown,
          uncertain: admission.uncertain.union(Set((q, true))),
        } else { ...admission, last: AcceptanceUnknown, uncertain: admission.uncertain.union(Set((q, false))) },
      cursors' = cursors, nextSequence' = nextSequence, workers' = workers, budget' = budget,
    }
  }

  // QosChannel::admit (admit_locked) for client sequence q with content
  // digest d.
  action admit(q: int, d: int): bool = {
    val saved = admission.receipts.select(r => r.sequence == q)
    all {
      ADMISSION,
      not(journal.fenced),
      if (saved != List())
        if (saved[0].digest == d)
          all {
            admission' = {
              ...admission, last: SavedReceipt, answers: admission.answers.union(Set((q, saved[0].position))),
            },
            journal' = journal, cursors' = cursors, cache' = cache, nextSequence' = nextSequence, workers' = workers, budget' = budget,
          }
        else refused(PayloadConflict)
      else if (q == admission.head + 1)
        if (activeSubscribers == Set()) refused(NoSubscriberObligation)
        else if (not(plan._1)) refused(CapacityExhausted)
        else if (UNCERTAIN_COMMITS)
          any {
            committed(q, d, plan._2),
            uncertainCommit(q, d, plan._2, true),
            uncertainCommit(q, d, plan._2, false),
          }
        else committed(q, d, plan._2)
      else if (q <= admission.head) refused(ReceiptExpired)
      else refused(Sequence),
    }
  }

  // Shutdown and reconstruction reopen the journal from what was
  // committed; every pending delivery of the old endpoints ends.
  action reconstruct: bool = all {
    journal.fenced,
    journal' = { ...journal, fenced: false },
    cursors' = SUBSCRIBERS.mapBy(s => { ...cursor(s), pending: 0 }),
    cache' = List(),
    workers' = { producer: Idle, reader: Idle, acker: Idle },
    nextSequence' = nextSequence, admission' = admission, budget' = budget,
  }

  // ---------------------------------------------------------------------
  // Steps

  action systemStep = {
    nondet s = SUBSCRIBERS.oneOf()
    any {
      publish, reserve, enterGate, publish_shared,
      receive(s), receiveCached(s), refillStarts(s), refill_shared_delivery(s),
      complete(s), completeStarts(s), complete_shared(s),
    }
  }

  action environmentStep = any {
    {
      nondet s = SUBSCRIBERS.oneOf()
      nondet start = STARTS.oneOf()
      subscribe(s, start)
    },
    {
      nondet s = SUBSCRIBERS.oneOf()
      any { disconnect(s), bind(s), retire(s), rewind(s), failHandling(s) }
    },
    {
      nondet q = 1.to(APPENDS + 1).oneOf()
      nondet d = Set(0, 1).oneOf()
      admit(q, d)
    },
    reconstruct,
  }

  action step = any { systemStep, environmentStep }

  // No step of the producer, the subscribers or the journal is enabled.
  val quiescent =
    not(publishEnabled) and not(reserveEnabled) and not(enterGateEnabled) and not(publishSharedEnabled)
      and not(refillSharedEnabled) and not(completeSharedEnabled)
      and SUBSCRIBERS.forall(s =>
        not(receiveEnabled(s)) and not(receiveCachedEnabled(s)) and not(refillStartsEnabled(s))
          and not(completeEnabled(s)) and not(completeStartsEnabled(s)))

  // ---------------------------------------------------------------------
  // Safety

  // Maintainers guide: "Only retire releases a subscriber's obligation";
  // State::retain_from: lossless retention "reports CapacityExhausted
  // instead of dropping a record that an active subscriber has not
  // completed". Storage keeps every entry after each unretired cursor,
  // connected or not.
  val retentionKeepsUnacknowledged = activeSubscribers.forall(s => cursor(s).position >= journal.trimmed)

  // QosChannelDefinition::capacity bounds the retained entries.
  val withinCapacity = retainedCount <= CAPACITY

  // Endpoint::complete refuses an acknowledgement that "would skip
  // unprocessed work": a subscriber acknowledges exactly the positions
  // after its cut, in order, each once.
  val acknowledgedInOrder =
    activeSubscribers.forall(s => cursor(s).handled == range(cursor(s).cut + 1, cursor(s).position + 1))

  // Receiver::receive delivers the entry after the cursor, one at a time
  // (Binding.pending), and only a retained one.
  val deliveryIsNextEntry = SUBSCRIBERS.forall(s =>
    cursor(s).pending > 0 implies (
      cursor(s).pending == cursor(s).position + 1 and cursor(s).pending <= journal.head
        and cursor(s).pending > journal.trimmed))

  // State::subscribed: a cursor starts within the retained history and
  // never passes the head.
  val cursorWithinJournal =
    activeSubscribers.forall(s => cursor(s).cut <= cursor(s).position and cursor(s).position <= journal.head)

  // Maintainers guide (admission receipts): "A retry returns the same
  // bounded receipt instead of appending again".
  val admissionAppendsOnce =
    1.to(APPENDS + 1).forall(q => journal.log.select(e => e.sequence == q).length() <= 1)

  // Every receipt returned to the client names the entry of its sequence.
  val receiptNamesItsEntry = admission.answers.forall(a =>
    a._2 >= 1 and a._2 <= journal.log.length() and journal.log[a._2 - 1].sequence == a._1)

  // Source admission records "a consecutive client sequence" with each
  // append.
  val admittedInSequence = ADMISSION implies journal.log.indices().forall(i => journal.log[i].sequence == i + 1)

  // "A full journal refuses a submission instead of losing an earlier
  // one": an admitted entry leaves storage only after every subscriber that
  // is not retired acknowledged it.
  val admittedEntriesKept = admission.answers.forall(a =>
    a._2 > journal.trimmed or activeSubscribers.forall(s => cursor(s).position >= a._2))

  // ---------------------------------------------------------------------
  // Progress over quiescent states

  // Every bound subscriber that is not retired has received and
  // acknowledged every entry.
  val caughtUp = SUBSCRIBERS.forall(s =>
    (active(s) and cursor(s).bound) implies (cursor(s).position == journal.head and cursor(s).pending == 0))

  // Every subscriber that is not retired receives every entry appended
  // after its cut, once it is connected.
  val everyEntryReachesEverySubscriber = (quiescent and not(journal.fenced)) implies caughtUp

  // Backpressure holds the producer back only for a disconnected
  // subscriber's backlog.
  val onlyDisconnectedHoldBack =
    (quiescent and not(ADMISSION) and not(journal.fenced) and activeSubscribers.forall(s => cursor(s).bound))
      implies nextSequence > APPENDS

  // Shared storage: "Waiting for capacity must not hold the transaction
  // gate", and "the lock order is group transaction gate, then channel
  // state". When nothing can move, no worker holds a lock.
  val noDeadlock = quiescent implies (workers.producer != Holding and workers.reader == Idle and workers.acker == Idle)

  // ---------------------------------------------------------------------
  // Liveness

  temporal everyEntryEventuallyReachesEverySubscriber =
    weakFair(systemStep, (journal, cursors, cache, nextSequence, admission, workers, budget))
      implies eventually(always(caughtUp))

  // ---------------------------------------------------------------------
  // Witnesses: each states the absence of a situation, and is expected to
  // be violated.

  // The producer waits for capacity.
  val witnessNeverHeldBack = not(producerHeldBack)
  // A disconnected subscriber's backlog holds the producer back.
  val witnessNoDisconnectedBacklog =
    not(producerHeldBack and SUBSCRIBERS.exists(s => active(s) and not(cursor(s).bound) and cursor(s).position < journal.head))
  // Retire released entries the retired subscriber had not acknowledged.
  val witnessRetireNeverReleases = not(SUBSCRIBERS.exists(s => cursor(s).state == Retired and cursor(s).retiredAt < journal.trimmed))
  // A subscriber retired and subscribed again from a new start.
  val witnessNoFreshSubscription =
    not(SUBSCRIBERS.exists(s => active(s) and cursor(s).retiredAt >= 0 and cursor(s).cut != cursor(s).retiredAt))
  // A rewound subscriber reads the retained history again.
  val witnessNoRereadAfterRewind = not(SUBSCRIBERS.exists(s => cursor(s).rewound and cursor(s).position > cursor(s).cut))
  // A late subscriber's cut is after entries appended before it subscribed.
  val witnessNoLateCut = not(SUBSCRIBERS.exists(s => LATE_SUBSCRIBERS.contains(s) and active(s) and cursor(s).cut > 0))
  // Everything appended reached every subscriber.
  val witnessNotAllDelivered =
    not(journal.head == APPENDS and SUBSCRIBERS.forall(s => active(s) and cursor(s).position == APPENDS))
  // An entry the journal trimmed had been acknowledged by every subscriber.
  val witnessNeverTrims = journal.trimmed == 0
  // A trim while a page is cached.
  val witnessNoTrimWithCachedPage = not(journal.trimmed > 0 and cache != List())
  // A retry is answered from its saved receipt.
  val witnessNoRetry = admission.last != SavedReceipt
  // A full journal refuses a submission.
  val witnessNoRefusal = admission.last != Refused(CapacityExhausted)
  // A retry with changed content is refused.
  val witnessNoPayloadConflict = admission.last != Refused(PayloadConflict)
  // A retry after its receipt left the window is refused.
  val witnessNoExpiredReceipt = admission.last != Refused(ReceiptExpired)
  // An uncertain commit that was written is resolved by a retry's receipt.
  val witnessNoResolvedUncertainCommit =
    not(admission.uncertain.exists(u => u._2 and admission.answers.exists(a => a._1 == u._1)))
  // An uncertain commit that was not written is admitted by a retry.
  val witnessNoRetriedLostCommit =
    not(admission.uncertain.exists(u => not(u._2) and admission.answers.exists(a => a._1 == u._1)))
  // The producer holds the gate while the subscriber needs a page refill.
  val witnessNoGateContention =
    not(workers.producer == Holding and SUBSCRIBERS.exists(s => wants(s) and present(s) and not(cached(s))))
}

// A lossless multicast journal with two subscribers, one of them added
// while the producer appends, under disconnects, retires, new
// subscriptions, rewinds and failed handlings.
// check: backpressure_multicast invariant retentionKeepsUnacknowledged holds
// check: backpressure_multicast invariant withinCapacity holds
// check: backpressure_multicast invariant acknowledgedInOrder holds
// check: backpressure_multicast invariant deliveryIsNextEntry holds
// check: backpressure_multicast invariant cursorWithinJournal holds
// check: backpressure_multicast invariant everyEntryReachesEverySubscriber holds
// check: backpressure_multicast invariant onlyDisconnectedHoldBack holds
// check: backpressure_multicast temporal everyEntryEventuallyReachesEverySubscriber holds
// check: backpressure_multicast invariant witnessNeverHeldBack violated -- witness: backpressure holds the producer back
// check: backpressure_multicast invariant witnessNoDisconnectedBacklog violated -- witness: a disconnected subscriber keeps its backlog
// check: backpressure_multicast invariant witnessRetireNeverReleases violated -- witness: retire releases the backlog
// check: backpressure_multicast invariant witnessNoFreshSubscription violated -- witness: a new subscription after retire starts fresh
// check: backpressure_multicast invariant witnessNoLateCut violated -- witness: a late subscriber's cut follows earlier appends
// check: backpressure_multicast invariant witnessNotAllDelivered violated -- witness: every entry reaches every subscriber
// check: backpressure_multicast invariant witnessNeverTrims violated -- witness: acknowledged entries are trimmed
// check: backpressure_multicast invariant witnessNoRereadAfterRewind violated -- witness: a rewound subscriber reads again
module backpressure_multicast {
  import journal(
    SUBSCRIBERS = Set("a", "b"), LATE_SUBSCRIBERS = Set("b"),
    CAPACITY = 2, APPENDS = 3, ADMISSION = false, RECEIPTS = 1, PAGE = 0,
    PLAN_FROM_CACHED_PAGE = false, MEMBERSHIP_BUDGET = 3, UNCERTAIN_COMMITS = false,
    SHARED_STORAGE = false, REFILL_STATE_THEN_GATE = false, WAIT_FOR_CAPACITY_UNDER_GATE = false
  ).*
}

// Source admission from one client session, with retries, changed content,
// a receipt window of one, uncertain commits and reconstruction.
// check: source_admission invariant admissionAppendsOnce holds
// check: source_admission invariant receiptNamesItsEntry holds
// check: source_admission invariant admittedInSequence holds
// check: source_admission invariant admittedEntriesKept holds
// check: source_admission invariant retentionKeepsUnacknowledged holds
// check: source_admission invariant withinCapacity holds
// check: source_admission invariant everyEntryReachesEverySubscriber holds
// check: source_admission invariant witnessNoRetry violated -- witness: a retry returns the saved receipt
// check: source_admission invariant witnessNoRefusal violated -- witness: a full journal refuses a submission
// check: source_admission invariant witnessNoPayloadConflict violated -- witness: changed content is refused
// check: source_admission invariant witnessNoExpiredReceipt violated -- witness: an expired receipt is refused
// check: source_admission invariant witnessNoResolvedUncertainCommit violated -- witness: an uncertain commit is resolved
// check: source_admission invariant witnessNoRetriedLostCommit violated -- witness: an unwritten uncertain commit is admitted on retry
// check: source_admission invariant witnessNeverTrims violated -- witness: acknowledged entries are trimmed
// check: source_admission invariant witnessNotAllDelivered violated -- witness: every admitted entry reaches the subscriber
module source_admission {
  import journal(
    SUBSCRIBERS = Set("a"), LATE_SUBSCRIBERS = Set(),
    CAPACITY = 1, APPENDS = 2, ADMISSION = true, RECEIPTS = 1, PAGE = 0,
    PLAN_FROM_CACHED_PAGE = false, MEMBERSHIP_BUDGET = 0, UNCERTAIN_COMMITS = true,
    SHARED_STORAGE = false, REFILL_STATE_THEN_GATE = false, WAIT_FOR_CAPACITY_UNDER_GATE = false
  ).*
}

// A paged journal: retention planned from the journal's metadata.
// check: paged_journal invariant retentionKeepsUnacknowledged holds
// check: paged_journal invariant withinCapacity holds
// check: paged_journal invariant everyEntryReachesEverySubscriber holds
// check: paged_journal invariant witnessNoTrimWithCachedPage violated -- witness: entries are trimmed while a page is cached
// check: paged_journal invariant witnessNotAllDelivered violated -- witness: every entry reaches every subscriber
module paged_journal {
  import journal(
    SUBSCRIBERS = Set("a", "b"), LATE_SUBSCRIBERS = Set(),
    CAPACITY = 3, APPENDS = 4, ADMISSION = false, RECEIPTS = 1, PAGE = 1,
    PLAN_FROM_CACHED_PAGE = false, MEMBERSHIP_BUDGET = 0, UNCERTAIN_COMMITS = false,
    SHARED_STORAGE = false, REFILL_STATE_THEN_GATE = false, WAIT_FOR_CAPACITY_UNDER_GATE = false
  ).*
}

// Before 70960b957: a shared journal planned its trim from the cached page,
// and trimmed an entry a slower subscriber had not acknowledged.
// check: retention_from_cached_page invariant retentionKeepsUnacknowledged violated -- 70960b957: plan shared QoS journal trimming from journal metadata, not the page cache
module retention_from_cached_page {
  import journal(
    SUBSCRIBERS = Set("a", "b"), LATE_SUBSCRIBERS = Set(),
    CAPACITY = 3, APPENDS = 4, ADMISSION = false, RECEIPTS = 1, PAGE = 1,
    PLAN_FROM_CACHED_PAGE = true, MEMBERSHIP_BUDGET = 0, UNCERTAIN_COMMITS = false,
    SHARED_STORAGE = false, REFILL_STATE_THEN_GATE = false, WAIT_FOR_CAPACITY_UNDER_GATE = false
  ).*
}

// A journal in a storage group: gate, then channel state, and capacity
// reserved before the gate.
// check: shared_storage invariant noDeadlock holds
// check: shared_storage invariant everyEntryReachesEverySubscriber holds
// check: shared_storage invariant retentionKeepsUnacknowledged holds
// check: shared_storage invariant witnessNoGateContention violated -- witness: the producer holds the gate while a refill waits for it
// check: shared_storage invariant witnessNotAllDelivered violated -- witness: every entry reaches the subscriber
// check: shared_storage invariant witnessNeverTrims violated -- witness: acknowledged entries are trimmed
module shared_storage {
  import journal(
    SUBSCRIBERS = Set("a"), LATE_SUBSCRIBERS = Set(),
    CAPACITY = 2, APPENDS = 3, ADMISSION = false, RECEIPTS = 1, PAGE = 1,
    PLAN_FROM_CACHED_PAGE = false, MEMBERSHIP_BUDGET = 0, UNCERTAIN_COMMITS = false,
    SHARED_STORAGE = true, REFILL_STATE_THEN_GATE = false, WAIT_FOR_CAPACITY_UNDER_GATE = false
  ).*
}

// A page refill that takes the channel state before the gate.
// check: refill_state_then_gate invariant noDeadlock violated -- witness: the reversed lock order the maintainers guide forbids deadlocks
module refill_state_then_gate {
  import journal(
    SUBSCRIBERS = Set("a"), LATE_SUBSCRIBERS = Set(),
    CAPACITY = 2, APPENDS = 2, ADMISSION = false, RECEIPTS = 1, PAGE = 1,
    PLAN_FROM_CACHED_PAGE = false, MEMBERSHIP_BUDGET = 0, UNCERTAIN_COMMITS = false,
    SHARED_STORAGE = true, REFILL_STATE_THEN_GATE = true, WAIT_FOR_CAPACITY_UNDER_GATE = false
  ).*
}

// A producer that waits for capacity while it holds the gate.
// check: capacity_wait_under_gate invariant noDeadlock violated -- witness: waiting for capacity under the gate deadlocks, as the maintainers guide warns
module capacity_wait_under_gate {
  import journal(
    SUBSCRIBERS = Set("a"), LATE_SUBSCRIBERS = Set(),
    CAPACITY = 1, APPENDS = 2, ADMISSION = false, RECEIPTS = 1, PAGE = 1,
    PLAN_FROM_CACHED_PAGE = false, MEMBERSHIP_BUDGET = 0, UNCERTAIN_COMMITS = false,
    SHARED_STORAGE = true, REFILL_STATE_THEN_GATE = false, WAIT_FOR_CAPACITY_UNDER_GATE = true
  ).*
}
