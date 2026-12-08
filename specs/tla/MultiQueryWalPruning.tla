------------------------ MODULE MultiQueryWalPruning ------------------------
(***************************************************************************)
(* TLA+ bug-hunting model of drasi-core's ACTUAL multi-query WAL pruning,  *)
(* subscription replay, bootstrap, and restart behavior.                   *)
(*                                                                         *)
(* Models the exact Rust code in:                                          *)
(*  - components/wals/redb/src/provider.rs (RedbWalProvider::read_from)    *)
(*  - lib/src/sources/base.rs (subscribe_with_replay,                      *)
(*    subscribe_with_bootstrap, compute_confirmed_position)                *)
(*  - components/sources/{application,http,grpc,otel}/src/lib.rs           *)
(*    (background prune_task with no startup fence)                        *)
(*  - lib/src/queries/manager.rs (start / stop / bootstrap / commit)       *)
(*                                                                         *)
(* Boolean feature toggles let us isolate each individual Rust behavior    *)
(* (TRUE = current Rust code, FALSE = proposed fix) and have TLC produce   *)
(* shortest counterexample traces for each bug.                            *)
(***************************************************************************)

EXTENDS Integers, FiniteSets

CONSTANTS
    QUERIES,                    \* e.g. {"q1", "q2"}
    MAX_EVENTS,                 \* e.g. 2
    MAX_CRASHES,                \* e.g. 1
    \* --- Current Rust behavior flags (TRUE = exact code in repo today) ---
    EMPTY_WAL_READ_NO_ERROR,    \* RedbWalProvider::read_from skips oldest check when len == 0
    NO_STARTUP_PRUNE_FENCE,     \* WAL sources prune before all persistent queries subscribe
    SKIP_U64_MAX_HANDLE,        \* compute_confirmed_position skips u64::MAX (bootstrapping/fresh)
    LATE_HANDLE_ON_REPLAY,      \* subscribe_with_replay registers position_handle AFTER read_from
    REMOVE_HANDLE_ON_STOP       \* DrasiQuery::stop removes handle so running queries prune past it

ASSUME MAX_EVENTS \in Nat /\ MAX_EVENTS >= 1
ASSUME MAX_CRASHES \in Nat

ABSENT  == -2   \* No entry in SourceBase.position_handles
U64_MAX == -1   \* Sentinel representing AtomicU64::new(u64::MAX) ("unconfirmed")

VARIABLES
    \* --- Source WAL state (RedbWalProvider) ---
    walEvents,          \* SUBSET (1..MAX_EVENTS): entries currently in EVENTS_TABLE
    walHead,            \* 0..MAX_EVENTS: persisted METADATA_TABLE["counter"]

    \* --- SourceBase in-memory state ---
    \* posHandles[q]: "ABSENT" | U64_MAX | 0..MAX_EVENTS
    posHandles,
    \* liveSubscribed[q]: TRUE once q's dispatcher is registered in SourceBase.dispatchers
    liveSubscribed,
    \* subscriptionsFenceOpen: models on_subscriptions_complete() fence (if enabled)
    fenceOpen,

    \* --- Per-query state ---
    \* qPhase[q]:
    \*   "NotStarted"     - configured persistent query, not yet started (or after crash)
    \*   "Bootstrapping"  - fresh enable_bootstrap=TRUE query running initial snapshot
    \*   "Subscribing"    - inside subscribe_with_replay AFTER capturing head & adding
    \*                      dispatcher, BEFORE calling wal.read_from()
    \*   "Running"        - actively consuming replay + live events
    \*   "Stopped"        - stopped via stop_query() (checkpoint retained on disk)
    \*   "Error"          - failed with WalError::PositionUnavailable under Strict
    qPhase,
    qReplayHead,        \* [QUERIES -> 0..MAX_EVENTS]: head captured in subscribe_with_replay
    qReplayQueue,       \* [QUERIES -> SUBSET (1..MAX_EVENTS)]: events loaded by read_from
    qLiveBuf,           \* [QUERIES -> SUBSET (1..MAX_EVENTS)]: live events delivered to channel
    qCp,                \* [QUERIES -> 0..MAX_EVENTS]: durable SourceCheckpoint.sequence
    qApplied,           \* [QUERIES -> SUBSET (1..MAX_EVENTS)]: durable applied events
    qBootstrapBoundary, \* [QUERIES -> 0..MAX_EVENTS]: WAL seq at/before bootstrap snapshot

    crashes             \* 0..MAX_CRASHES

vars == <<
    walEvents, walHead, posHandles, liveSubscribed, fenceOpen,
    qPhase, qReplayHead, qReplayQueue, qLiveBuf, qCp, qApplied, qBootstrapBoundary,
    crashes
>>

MinOf(S) == CHOOSE x \in S : \A y \in S : x <= y

\* All queries that are currently registered in posHandles with a confirmed integer value.
ConfirmedHandles ==
    { posHandles[q] : q \in { qq \in QUERIES :
        posHandles[qq] >= 0 } }

\* If SKIP_U64_MAX_HANDLE is FALSE, any registered U64_MAX handle blocks pruning
\* (or pins watermark at 0).
HasBlockingUnconfirmedHandle ==
    /\ ~SKIP_U64_MAX_HANDLE
    /\ \E q \in QUERIES : posHandles[q] = U64_MAX

\* Exact model of SourceBase::compute_confirmed_position() (lib/src/sources/base.rs:521-534)
\* combined with optional startup fence / stopped-query floor.
PruneCeiling ==
    IF (~NO_STARTUP_PRUNE_FENCE) /\ (~fenceOpen)
    THEN 0
    ELSE IF HasBlockingUnconfirmedHandle
    THEN 0
    ELSE IF ConfirmedHandles = {}
    THEN 0
    ELSE LET liveMin == MinOf(ConfirmedHandles) IN
         IF REMOVE_HANDLE_ON_STOP
         THEN liveMin
         ELSE \* If stopped queries still protect their checkpoint:
              MinOf({liveMin} \cup { qCp[q] : q \in { qq \in QUERIES : qPhase[qq] \in {"Stopped", "NotStarted"} } })

-----------------------------------------------------------------------------
(* Initial State: Source started, two persistent Strict queries configured *)
-----------------------------------------------------------------------------

Init ==
    /\ walEvents = {}
    /\ walHead = 0
    /\ posHandles = [q \in QUERIES |-> ABSENT]
    /\ liveSubscribed = [q \in QUERIES |-> FALSE]
    /\ fenceOpen = FALSE
    /\ qPhase = [q \in QUERIES |-> "NotStarted"]
    /\ qReplayHead = [q \in QUERIES |-> 0]
    /\ qReplayQueue = [q \in QUERIES |-> {}]
    /\ qLiveBuf = [q \in QUERIES |-> {}]
    /\ qCp = [q \in QUERIES |-> 0]
    /\ qApplied = [q \in QUERIES |-> {}]
    /\ qBootstrapBoundary = [q \in QUERIES |-> 0]
    /\ crashes = 0

-----------------------------------------------------------------------------
(* 1. Source WAL Append + Live Dispatch *)
-----------------------------------------------------------------------------

\* Producer appends next event to WAL (RejectIncoming, unbounded for MAX_EVENTS=2)
\* and dispatches it to all currently subscribed live dispatchers.
WalAppendAndDispatch ==
    /\ walHead < MAX_EVENTS
    /\ LET seq == walHead + 1 IN
       /\ walHead' = seq
       /\ walEvents' = walEvents \cup {seq}
       /\ qLiveBuf' = [q \in QUERIES |->
            IF liveSubscribed[q] THEN qLiveBuf[q] \cup {seq} ELSE qLiveBuf[q]]
    /\ UNCHANGED <<
        posHandles, liveSubscribed, fenceOpen,
        qPhase, qReplayHead, qReplayQueue, qCp, qApplied, qBootstrapBoundary, crashes
       >>

-----------------------------------------------------------------------------
(* 2. Background WAL Prune Task (application/http/grpc/otel src/lib.rs) *)
-----------------------------------------------------------------------------

\* Periodic prune_task: computes confirmed position and deletes all WAL entries <= confirmed.
WalPrune ==
    /\ LET confirmed == PruneCeiling IN
       /\ confirmed > 0
       /\ \E s \in walEvents : s <= confirmed
       /\ walEvents' = { s \in walEvents : s > confirmed }
    /\ UNCHANGED <<
        walHead, posHandles, liveSubscribed, fenceOpen,
        qPhase, qReplayHead, qReplayQueue, qLiveBuf, qCp, qApplied, qBootstrapBoundary, crashes
       >>

\* LifecycleManager calls source.on_subscriptions_complete() once all queries have subscribed.
OpenStartupFence ==
    /\ ~fenceOpen
    /\ \A q \in QUERIES : qPhase[q] \in {"Running", "Bootstrapping"}
    /\ fenceOpen' = TRUE
    /\ UNCHANGED <<
        walEvents, walHead, posHandles, liveSubscribed,
        qPhase, qReplayHead, qReplayQueue, qLiveBuf, qCp, qApplied, qBootstrapBoundary, crashes
       >>

-----------------------------------------------------------------------------
(* 3. Query Fresh Bootstrap Path (enable_bootstrap = TRUE, no checkpoint) *)
-----------------------------------------------------------------------------

\* Fresh query subscribes with bootstrap: dispatcher added, handle created at U64_MAX.
\* Mirrors SourceBase::subscribe_with_bootstrap (lib/src/sources/base.rs:975).
QueryStartFreshBootstrap(q) ==
    /\ qPhase[q] = "NotStarted"
    /\ qCp[q] = 0
    /\ qApplied[q] = {}
    /\ qPhase' = [qPhase EXCEPT ![q] = "Bootstrapping"]
    /\ liveSubscribed' = [liveSubscribed EXCEPT ![q] = TRUE]
    /\ posHandles' = [posHandles EXCEPT ![q] = U64_MAX]
    /\ qBootstrapBoundary' = [qBootstrapBoundary EXCEPT ![q] = walHead]
    /\ UNCHANGED <<
        walEvents, walHead, fenceOpen,
        qReplayHead, qReplayQueue, qLiveBuf, qCp, qApplied, crashes
       >>

\* Bootstrap finishes: snapshot captured state up to qBootstrapBoundary,
\* query transitions to Running and starts draining qLiveBuf.
\* (Note: for NoOpBootstrapProvider / transient WAL sources, bootstrap does NOT
\* write a source checkpoint — it only writes result_sequence=0 and config_hash,
\* so qCp remains 0 and handle remains U64_MAX until first live event commits!)
QueryFinishBootstrap(q) ==
    /\ qPhase[q] = "Bootstrapping"
    /\ qPhase' = [qPhase EXCEPT ![q] = "Running"]
    /\ UNCHANGED <<
        walEvents, walHead, posHandles, liveSubscribed, fenceOpen,
        qReplayHead, qReplayQueue, qLiveBuf, qCp, qApplied, qBootstrapBoundary, crashes
       >>

-----------------------------------------------------------------------------
(* 4. Query Subscribe-With-Replay Path (lib/src/sources/base.rs:1030-1122) *)
-----------------------------------------------------------------------------

\* Step 1 of subscribe_with_replay:
\*   - Captures head = wal.head_sequence() under dispatchers write lock
\*   - Registers live dispatcher
\*   - Releases lock BEFORE calling wal.read_from()
\*   - If LATE_HANDLE_ON_REPLAY = TRUE (actual Rust code!), position_handle is NOT
\*     created yet; if FALSE (proposed fix), position_handle is seeded to qCp[q] NOW.
QuerySubscribeReplayBegin(q) ==
    /\ qPhase[q] \in {"NotStarted", "Stopped"}
    /\ qPhase' = [qPhase EXCEPT ![q] = "Subscribing"]
    /\ liveSubscribed' = [liveSubscribed EXCEPT ![q] = TRUE]
    /\ qReplayHead' = [qReplayHead EXCEPT ![q] = walHead]
    /\ qLiveBuf' = [qLiveBuf EXCEPT ![q] = {}]
    /\ posHandles' = IF LATE_HANDLE_ON_REPLAY
                     THEN posHandles
                     ELSE [posHandles EXCEPT ![q] = qCp[q]]
    /\ UNCHANGED <<
        walEvents, walHead, fenceOpen,
        qReplayQueue, qCp, qApplied, qBootstrapBoundary, crashes
       >>

\* Step 2 of subscribe_with_replay:
\*   - Calls wal.read_from(source_id, qCp[q] + 1)
\*   - Exact model of RedbWalProvider::read_from (components/wals/redb/src/provider.rs:299-315):
\*       * If walEvents # {} and (qCp[q] + 1) < MinOf(walEvents) -> PositionUnavailable!
\*       * If walEvents = {} and qCp[q] < qReplayHead[q]:
\*           - When EMPTY_WAL_READ_NO_ERROR = TRUE (ACTUAL RUST CODE!):
\*             returns Ok(vec![]) silently!
\*           - When EMPTY_WAL_READ_NO_ERROR = FALSE (fix):
\*             returns Err(PositionUnavailable)!
\*   - Creates & seeds position_handle to qCp[q] after read_from succeeds.
QuerySubscribeReplayReadWal(q) ==
    /\ qPhase[q] = "Subscribing"
    /\ LET reqSeq == qCp[q] + 1
           head   == qReplayHead[q]
       IN
       IF qCp[q] >= head
       THEN \* Nothing to replay
            /\ qReplayQueue' = [qReplayQueue EXCEPT ![q] = {}]
            /\ posHandles' = [posHandles EXCEPT ![q] = qCp[q]]
            /\ qPhase' = [qPhase EXCEPT ![q] = "Running"]
       ELSE IF walEvents # {} /\ reqSeq < MinOf(walEvents)
       THEN \* Detected WAL gap -> Strict query fails with PositionUnavailable
            /\ qPhase' = [qPhase EXCEPT ![q] = "Error"]
            /\ liveSubscribed' = [liveSubscribed EXCEPT ![q] = FALSE]
            /\ posHandles' = [posHandles EXCEPT ![q] = ABSENT]
            /\ UNCHANGED qReplayQueue
       ELSE IF walEvents = {} /\ (~EMPTY_WAL_READ_NO_ERROR)
       THEN \* Fixed RedbWalProvider detects empty-after-prune gap -> PositionUnavailable
            /\ qPhase' = [qPhase EXCEPT ![q] = "Error"]
            /\ liveSubscribed' = [liveSubscribed EXCEPT ![q] = FALSE]
            /\ posHandles' = [posHandles EXCEPT ![q] = ABSENT]
            /\ UNCHANGED qReplayQueue
       ELSE \* Either events exist starting at <= reqSeq, OR EMPTY_WAL_READ_NO_ERROR bug!
            /\ qReplayQueue' = [qReplayQueue EXCEPT ![q] =
                    { s \in walEvents : s >= reqSeq /\ s <= head }]
            /\ posHandles' = [posHandles EXCEPT ![q] = qCp[q]]
            /\ qPhase' = [qPhase EXCEPT ![q] = "Running"]
    /\ IF qPhase'[q] = "Error"
       THEN UNCHANGED <<walEvents, walHead, fenceOpen, qReplayHead, qLiveBuf, qCp, qApplied, qBootstrapBoundary, crashes>>
       ELSE UNCHANGED <<walEvents, walHead, liveSubscribed, fenceOpen, qReplayHead, qLiveBuf, qCp, qApplied, qBootstrapBoundary, crashes>>

-----------------------------------------------------------------------------
(* 5. Query Processes Next Event (ReplayThenLiveReceiver + SequenceDedup) *)
-----------------------------------------------------------------------------

\* Drains replay queue first (in sequence order), then live buffer (in sequence order).
\* SequenceDedup skips any seq <= qCp[q]; otherwise commits atomically and updates
\* position_handle.
QueryProcessNextEvent(q) ==
    /\ qPhase[q] = "Running"
    /\ IF qReplayQueue[q] # {}
       THEN LET seq == MinOf(qReplayQueue[q]) IN
            /\ qReplayQueue' = [qReplayQueue EXCEPT ![q] = qReplayQueue[q] \ {seq}]
            /\ IF seq <= qCp[q]
               THEN UNCHANGED <<qCp, qApplied, posHandles>>
               ELSE /\ qCp' = [qCp EXCEPT ![q] = seq]
                    /\ qApplied' = [qApplied EXCEPT ![q] = qApplied[q] \cup {seq}]
                    /\ posHandles' = [posHandles EXCEPT ![q] = seq]
            /\ UNCHANGED qLiveBuf
       ELSE /\ qLiveBuf[q] # {}
            /\ LET seq == MinOf(qLiveBuf[q]) IN
               /\ qLiveBuf' = [qLiveBuf EXCEPT ![q] = qLiveBuf[q] \ {seq}]
               /\ IF seq <= qCp[q]
                  THEN UNCHANGED <<qCp, qApplied, posHandles>>
                  ELSE /\ qCp' = [qCp EXCEPT ![q] = seq]
                       /\ qApplied' = [qApplied EXCEPT ![q] = qApplied[q] \cup {seq}]
                       /\ posHandles' = [posHandles EXCEPT ![q] = seq]
               /\ UNCHANGED qReplayQueue
    /\ UNCHANGED <<walEvents, walHead, liveSubscribed, fenceOpen, qPhase, qReplayHead, qBootstrapBoundary, crashes>>

-----------------------------------------------------------------------------
(* 6. Query Stop (stop_query) & Process Crash *)
-----------------------------------------------------------------------------

\* User stops a single query via stop_query() while other queries keep running.
\* Mirrors DrasiQuery::stop (lib/src/queries/manager.rs:3818) which removes handle
\* (and cleanup_stale_handles which drops handles when Arc is dropped).
QueryStop(q) ==
    /\ qPhase[q] = "Running"
    /\ qPhase' = [qPhase EXCEPT ![q] = "Stopped"]
    /\ liveSubscribed' = [liveSubscribed EXCEPT ![q] = FALSE]
    /\ qLiveBuf' = [qLiveBuf EXCEPT ![q] = {}]
    /\ qReplayQueue' = [qReplayQueue EXCEPT ![q] = {}]
    /\ posHandles' = IF REMOVE_HANDLE_ON_STOP
                     THEN [posHandles EXCEPT ![q] = ABSENT]
                     ELSE posHandles
    /\ UNCHANGED <<walEvents, walHead, fenceOpen, qReplayHead, qCp, qApplied, qBootstrapBoundary, crashes>>

\* Full process crash & restart: all volatile state (handles, channels, fence,
\* replay queues) is wiped; durable WAL (walEvents, walHead) and per-query
\* durable checkpoints (qCp, qApplied) survive.
ProcessCrash ==
    /\ crashes < MAX_CRASHES
    /\ \E q \in QUERIES : qPhase[q] \in {"Running", "Bootstrapping", "Subscribing"}
    /\ crashes' = crashes + 1
    /\ posHandles' = [q \in QUERIES |-> ABSENT]
    /\ liveSubscribed' = [q \in QUERIES |-> FALSE]
    /\ fenceOpen' = FALSE
    /\ qPhase' = [q \in QUERIES |-> IF qPhase[q] = "Error" THEN "Error" ELSE "NotStarted"]
    /\ qReplayHead' = [q \in QUERIES |-> 0]
    /\ qReplayQueue' = [q \in QUERIES |-> {}]
    /\ qLiveBuf' = [q \in QUERIES |-> {}]
    /\ UNCHANGED <<walEvents, walHead, qCp, qApplied, qBootstrapBoundary>>

-----------------------------------------------------------------------------
(* Next-State Relation *)
-----------------------------------------------------------------------------

Next ==
    \/ WalAppendAndDispatch
    \/ WalPrune
    \/ OpenStartupFence
    \/ (\E q \in QUERIES : QueryStartFreshBootstrap(q))
    \/ (\E q \in QUERIES : QueryFinishBootstrap(q))
    \/ (\E q \in QUERIES : QuerySubscribeReplayBegin(q))
    \/ (\E q \in QUERIES : QuerySubscribeReplayReadWal(q))
    \/ (\E q \in QUERIES : QueryProcessNextEvent(q))
    \/ (\E q \in QUERIES : QueryStop(q))
    \/ ProcessCrash

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
(* Safety Invariants — What drasi-core's Strict Durability Promises *)
-----------------------------------------------------------------------------

\* INVARIANT 1 (CRITICAL): No silent data loss!
\* For any query that has committed up to qCp[q] (and did not start with a
\* snapshot boundary covering earlier events), EVERY WAL sequence 1..qCp[q]
\* MUST have been applied — no sequence may ever be silently skipped!
NoSilentDataLoss ==
    \A q \in QUERIES :
        (qBootstrapBoundary[q] = 0 /\ qCp[q] > 0) =>
            (qApplied[q] = 1..qCp[q])

\* INVARIANT 2 (HIGH): Under RejectIncoming + Strict, safe WAL pruning MUST NEVER
\* cause a persistent query to hit WalError::PositionUnavailable!
NoSpuriousPositionUnavailable ==
    \A q \in QUERIES : qPhase[q] # "Error"

=============================================================================
