------------------------- MODULE DurabilityProtocol -------------------------
(***************************************************************************)
(* Formal specification of drasi-core's end-to-end durability protocol     *)
(* spanning three independent storage boundaries:                          *)
(*                                                                         *)
(*  1. Source WAL (WalProvider / RedbWalProvider)                          *)
(*     - Monotonic sequence counter (walHead) vs. committed entries        *)
(*     - Capacity policies: RejectIncoming | OverwriteOldest               *)
(*     - Safe pruning bounded by SourceBase::compute_confirmed_position    *)
(*                                                                         *)
(*  2. Query Persistent Index (RocksDB / Garnet)                           *)
(*     - Atomic SessionGuard committing: index state, CheckpointStore,     *)
(*       OutboxWriter (append_and_trim), LiveResultsWriter, result seq     *)
(*     - Volatile mirrors: QueryOutputState, SequenceDedup, positionHandle *)
(*     - Two-phase crash-safe AutoReset (output_reset_in_progress_hash)    *)
(*     - RecoveryPolicy: Strict | AutoReset                                *)
(*                                                                         *)
(*  3. Reaction State Store (StateStoreProvider / ReactionCheckpoint)      *)
(*     - Independent checkpoint persistence after external side effect     *)
(*     - Crash window between side effect and checkpoint write             *)
(*     - ReactionRecoveryPolicy: Strict | AutoReset | AutoSkipGap          *)
(***************************************************************************)

EXTENDS Integers, FiniteSets

CONSTANTS
    MAX_EVENTS,        \* Bound on total source events appended to WAL (e.g., 3)
    WAL_CAPACITY,      \* Max retained WAL events before capacity policy triggers
    OUTBOX_CAPACITY,   \* Max retained outbox entries per query (append_and_trim)
    MAX_CRASHES,       \* Bound on process crashes for finite model checking
    CAPACITY_POLICY,   \* "RejectIncoming" or "OverwriteOldest"
    RECOVERY_POLICY,   \* "Strict" or "AutoReset"
    REACTION_POLICY    \* "Strict", "AutoReset", or "AutoSkipGap"

ASSUME MAX_EVENTS \in Nat /\ MAX_EVENTS >= 1
ASSUME WAL_CAPACITY \in Nat /\ WAL_CAPACITY >= 1
ASSUME OUTBOX_CAPACITY \in Nat /\ OUTBOX_CAPACITY >= 1
ASSUME MAX_CRASHES \in Nat
ASSUME CAPACITY_POLICY \in {"RejectIncoming", "OverwriteOldest"}
ASSUME RECOVERY_POLICY \in {"Strict", "AutoReset"}
ASSUME REACTION_POLICY \in {"Strict", "AutoReset", "AutoSkipGap"}

VARIABLES
    \* --- Source WAL durable & volatile state ---
    walPersisted,      \* SUBSET (1..MAX_EVENTS): retained persisted WAL seqs
    walCommittedMax,   \* 0..MAX_EVENTS: highest seq ever committed to WAL
    walHead,           \* 0..MAX_EVENTS: in-memory AtomicU64 counter
    walPrunedUpTo,     \* 0..MAX_EVENTS: highest seq pruned or evicted
    walPendingSeq,     \* 0..MAX_EVENTS: seq allocated in walHead, not yet committed (0 = none)

    \* --- Query durable state (atomic within index SessionGuard) ---
    qApplied,          \* SUBSET (1..MAX_EVENTS): source seqs applied to index
    qSourceCp,         \* 0..MAX_EVENTS: persisted SourceCheckpoint.sequence
    qResultSeq,        \* 0..MAX_EVENTS: persisted result sequence (output seq)
    qOutbox,           \* SUBSET (1..MAX_EVENTS): persisted outbox result seqs
    qLiveResults,      \* SUBSET (1..MAX_EVENTS): persisted live result set (mirrors qApplied)
    qGeneration,       \* Nat: output generation, bumped on each AutoReset
    qConfigMarker,     \* "Valid" | "ResetInProgress" (models output_reset_in_progress_hash)

    \* --- Query volatile / in-flight session state ---
    qSessionActive,    \* BOOLEAN: SessionGuard open
    qStagedSeq,        \* 0..MAX_EVENTS: source seq staged in open SessionGuard
    qMemDedup,         \* 0..MAX_EVENTS: SequenceDedup in-memory checkpoint
    qMemResultSeq,     \* 0..MAX_EVENTS: QueryOutputState.as_of_sequence
    qPositionHandle,   \* 0..MAX_EVENTS: confirmed position shared with SourceBase
    qStatus,           \* "Running" | "Crashed" | "AutoResetWiping" | "Error"

    \* --- Reaction durable, volatile, and external state ---
    rCpSeq,            \* 0..MAX_EVENTS: persisted ReactionCheckpoint.sequence
    rCpGen,            \* Nat: generation matching rCpSeq
    rPendingSeq,       \* 0..MAX_EVENTS: side-effect done, checkpoint not yet persisted
    rPendingGen,       \* Nat: generation of rPendingSeq
    rDelivered,        \* SUBSET (Nat \X (1..MAX_EVENTS)): external side effects delivered
    rSyncedBySnapshot, \* BOOLEAN: true if reaction caught up via AutoReset snapshot
    rStatus,           \* "Running" | "Crashed" | "Error"

    \* --- Model-checking fault budget ---
    crashes            \* 0..MAX_CRASHES

vars == <<
    walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
    qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
    qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
    rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
    crashes
>>

MaxGen == MAX_CRASHES + 2

MinOf(S) == CHOOSE x \in S : \A y \in S : x <= y
MaxOf(S) == CHOOSE x \in S : \A y \in S : x >= y

\* Helper: next retain_from floor matching lib/src/queries/manager.rs:
\*   next_seq.saturating_sub(outbox_capacity).saturating_add(1)
RetainFrom(nextSeq) ==
    IF nextSeq >= OUTBOX_CAPACITY THEN (nextSeq - OUTBOX_CAPACITY) + 1 ELSE 1

-----------------------------------------------------------------------------
(* Initial State *)
-----------------------------------------------------------------------------

Init ==
    /\ walPersisted = {}
    /\ walCommittedMax = 0
    /\ walHead = 0
    /\ walPrunedUpTo = 0
    /\ walPendingSeq = 0
    /\ qApplied = {}
    /\ qSourceCp = 0
    /\ qResultSeq = 0
    /\ qOutbox = {}
    /\ qLiveResults = {}
    /\ qGeneration = 0
    /\ qConfigMarker = "Valid"
    /\ qSessionActive = FALSE
    /\ qStagedSeq = 0
    /\ qMemDedup = 0
    /\ qMemResultSeq = 0
    /\ qPositionHandle = 0
    /\ qStatus = "Running"
    /\ rCpSeq = 0
    /\ rCpGen = 0
    /\ rPendingSeq = 0
    /\ rPendingGen = 0
    /\ rDelivered = {}
    /\ rSyncedBySnapshot = FALSE
    /\ rStatus = "Running"
    /\ crashes = 0

-----------------------------------------------------------------------------
(* 1. Source WAL Actions (WalProvider / RedbWalProvider) *)
-----------------------------------------------------------------------------

\* Allocate next sequence in memory (AtomicU64) before redb write transaction commits.
\* Under RejectIncoming, rejects if retained WAL count is already at WAL_CAPACITY.
WalStartAppend ==
    /\ walPendingSeq = 0
    /\ walHead < MAX_EVENTS
    /\ (CAPACITY_POLICY = "OverwriteOldest" \/ Cardinality(walPersisted) < WAL_CAPACITY)
    /\ LET nextSeq == walHead + 1 IN
       /\ walHead' = nextSeq
       /\ walPendingSeq' = nextSeq
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walPrunedUpTo,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Commit the pending WAL write transaction to redb.
\* Under OverwriteOldest, evicts the oldest entry if already at WAL_CAPACITY.
WalCommitAppend ==
    /\ walPendingSeq > 0
    /\ LET seq == walPendingSeq IN
       IF Cardinality(walPersisted) >= WAL_CAPACITY /\ CAPACITY_POLICY = "OverwriteOldest"
       THEN LET oldest == MinOf(walPersisted) IN
            /\ walPersisted' = (walPersisted \ {oldest}) \cup {seq}
            /\ walPrunedUpTo' = IF oldest > walPrunedUpTo THEN oldest ELSE walPrunedUpTo
            /\ walCommittedMax' = seq
            /\ walPendingSeq' = 0
       ELSE /\ walPersisted' = walPersisted \cup {seq}
            /\ walCommittedMax' = seq
            /\ walPendingSeq' = 0
            /\ UNCHANGED walPrunedUpTo
    /\ UNCHANGED <<
        walHead,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Failed WAL write transaction before commit: counter stays ahead in memory,
\* nothing persisted (documented in WalProvider::head_sequence).
\* To preserve sequence contiguity for subsequent committed entries in this
\* simplified model, we model a rollback where the counter resets on reopen
\* (or here we only allow append failure on crash via ProcessCrash).

\* Prune WAL up to the minimum confirmed position reported via position_handle.
\* Mirrors SourceBase::compute_confirmed_position + WalProvider::prune_up_to.
WalPrune ==
    /\ qPositionHandle > walPrunedUpTo
    /\ \E pruneSeq \in (walPrunedUpTo + 1)..qPositionHandle :
        /\ walPrunedUpTo' = pruneSeq
        /\ walPersisted' = { s \in walPersisted : s > pruneSeq }
    /\ UNCHANGED <<
        walCommittedMax, walHead, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

-----------------------------------------------------------------------------
(* 2. Query Atomic Session & Recovery Actions *)
-----------------------------------------------------------------------------

\* Begin a SessionGuard and stage processing of the next unapplied WAL event.
\* SequenceDedup skips any event with seq <= qMemDedup.
QueryBeginAndStage ==
    /\ qStatus = "Running"
    /\ qConfigMarker = "Valid"
    /\ ~qSessionActive
    /\ LET nextSeq == qMemDedup + 1 IN
       /\ nextSeq \in walPersisted
       /\ qSessionActive' = TRUE
       /\ qStagedSeq' = nextSeq
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Detect WAL gap while running (e.g., OverwriteOldest evicted nextSeq before query read it).
QueryDetectRunningWalGap ==
    /\ qStatus = "Running"
    /\ ~qSessionActive
    /\ walPrunedUpTo > qMemDedup
    /\ IF RECOVERY_POLICY = "Strict"
       THEN /\ qStatus' = "Error"
            /\ UNCHANGED <<qConfigMarker>>
       ELSE /\ qConfigMarker' = "ResetInProgress"
            /\ qStatus' = "AutoResetWiping"
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Atomically commit SessionGuard: index + source checkpoint + outbox (append_and_trim)
\* + live results + result sequence commit together; then update volatile state.
QueryCommit ==
    /\ qStatus = "Running"
    /\ qSessionActive
    /\ qStagedSeq > 0
    /\ LET srcSeq  == qStagedSeq
           nextOut == qResultSeq + 1
           floor   == RetainFrom(nextOut)
       IN
       /\ qApplied' = qApplied \cup {srcSeq}
       /\ qSourceCp' = srcSeq
       /\ qResultSeq' = nextOut
       /\ qOutbox' = { s \in (qOutbox \cup {nextOut}) : s >= floor }
       /\ qLiveResults' = qLiveResults \cup {srcSeq}
       /\ qSessionActive' = FALSE
       /\ qStagedSeq' = 0
       \* Post-commit volatile updates (apply_committed_sequence + SequenceDedup + position_handle)
       /\ qMemDedup' = srcSeq
       /\ qMemResultSeq' = nextOut
       /\ qPositionHandle' = srcSeq
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qGeneration, qConfigMarker, qStatus,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Roll back open SessionGuard (error during processing or guard dropped before commit).
\* Durable state is completely untouched.
QueryRollback ==
    /\ qStatus = "Running"
    /\ qSessionActive
    /\ qSessionActive' = FALSE
    /\ qStagedSeq' = 0
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Complete two-phase AutoReset wipe: bump generation, clear index/outbox/live results/
\* checkpoints, advance source checkpoint to current WAL floor (re-bootstrap baseline),
\* and restore config marker to "Valid".
QueryFinishAutoReset ==
    /\ qStatus = "AutoResetWiping"
    /\ qConfigMarker = "ResetInProgress"
    /\ qGeneration < MaxGen
    /\ qApplied' = {}
    /\ qSourceCp' = walPrunedUpTo
    /\ qResultSeq' = 0
    /\ qOutbox' = {}
    /\ qLiveResults' = {}
    /\ qGeneration' = qGeneration + 1
    /\ qConfigMarker' = "Valid"
    /\ qSessionActive' = FALSE
    /\ qStagedSeq' = 0
    /\ qMemDedup' = walPrunedUpTo
    /\ qMemResultSeq' = 0
    /\ qPositionHandle' = walPrunedUpTo
    /\ qStatus' = "Running"
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Restart query after crash:
\*  - If ResetInProgress marker is persisted, resume interrupted AutoReset wipe.
\*  - If WAL has a gap (walPrunedUpTo > qSourceCp), apply RECOVERY_POLICY.
\*  - Otherwise hydrate volatile state (QueryOutputState, SequenceDedup) from durable store.
QueryRestart ==
    /\ qStatus = "Crashed"
    /\ IF qConfigMarker = "ResetInProgress"
       THEN \* Detected interrupted AutoReset via output_reset_in_progress_hash
            /\ qStatus' = "AutoResetWiping"
            /\ UNCHANGED <<qConfigMarker, qMemDedup, qMemResultSeq, qPositionHandle>>
       ELSE IF walPrunedUpTo > qSourceCp
            THEN IF RECOVERY_POLICY = "Strict"
                 THEN /\ qStatus' = "Error"
                      /\ UNCHANGED <<qConfigMarker, qMemDedup, qMemResultSeq, qPositionHandle>>
                 ELSE \* Phase 1 of AutoReset: persist ResetInProgress marker first
                      /\ qConfigMarker' = "ResetInProgress"
                      /\ qStatus' = "AutoResetWiping"
                      /\ UNCHANGED <<qMemDedup, qMemResultSeq, qPositionHandle>>
            ELSE \* Clean resume: hydrate volatile state from durable stores
                 /\ qMemDedup' = qSourceCp
                 /\ qMemResultSeq' = qResultSeq
                 /\ qPositionHandle' = qSourceCp
                 /\ qStatus' = "Running"
                 /\ UNCHANGED <<qConfigMarker>>
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration,
        qSessionActive, qStagedSeq,
        rCpSeq, rCpGen, rPendingSeq, rPendingGen, rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

-----------------------------------------------------------------------------
(* 3. Reaction Delivery, Checkpointing & Recovery Actions *)
-----------------------------------------------------------------------------

\* Reaction receives the next result sequence from the query's outbox and executes
\* its external side effect BEFORE writing its checkpoint to StateStoreProvider.
ReactionDeliverSideEffect ==
    /\ rStatus = "Running"
    /\ qStatus = "Running"
    /\ rPendingSeq = 0
    /\ rCpGen = qGeneration
    /\ LET nextSeq == rCpSeq + 1 IN
       /\ nextSeq \in qOutbox
       /\ rPendingSeq' = nextSeq
       /\ rPendingGen' = qGeneration
       /\ rDelivered' = rDelivered \cup {<<qGeneration, nextSeq>>}
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rCpSeq, rCpGen, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Persist ReactionCheckpoint to StateStoreProvider after side effect succeeds.
ReactionCommitCheckpoint ==
    /\ rStatus = "Running"
    /\ rPendingSeq > 0
    /\ rCpSeq' = rPendingSeq
    /\ rCpGen' = rPendingGen
    /\ rPendingSeq' = 0
    /\ rPendingGen' = 0
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rDelivered, rSyncedBySnapshot, rStatus,
        crashes
       >>

\* Reaction restarts (or notices generation/outbox mismatch) once query is Running.
ReactionRestartOrReconcile ==
    /\ qStatus = "Running"
    /\ (rStatus = "Crashed" \/ (rStatus = "Running" /\ rPendingSeq = 0 /\ rCpGen # qGeneration))
    /\ LET genMismatch == (rCpGen # qGeneration)
           nextSeq     == rCpSeq + 1
           outboxGap   == (~genMismatch) /\ (qResultSeq > rCpSeq) /\ (nextSeq \notin qOutbox)
       IN
       IF (~genMismatch) /\ (~outboxGap)
       THEN \* Clean resume from outbox (or already caught up)
            /\ rStatus' = "Running"
            /\ UNCHANGED <<rCpSeq, rCpGen, rSyncedBySnapshot>>
       ELSE CASE REACTION_POLICY = "Strict" ->
                /\ rStatus' = "Error"
                /\ UNCHANGED <<rCpSeq, rCpGen, rSyncedBySnapshot>>
            [] REACTION_POLICY = "AutoReset" ->
                \* Hydrate from query's durable LiveResults snapshot at (qGeneration, qResultSeq)
                /\ rCpGen' = qGeneration
                /\ rCpSeq' = qResultSeq
                /\ rSyncedBySnapshot' = TRUE
                /\ rStatus' = "Running"
            [] REACTION_POLICY = "AutoSkipGap" ->
                \* Skip gap to oldest retained outbox entry (or current qResultSeq if empty)
                /\ rCpGen' = qGeneration
                /\ rCpSeq' = IF qOutbox = {} THEN qResultSeq ELSE MinOf(qOutbox) - 1
                /\ rSyncedBySnapshot' = TRUE
                /\ rStatus' = "Running"
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walHead, walPrunedUpTo, walPendingSeq,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        qSessionActive, qStagedSeq, qMemDedup, qMemResultSeq, qPositionHandle, qStatus,
        rPendingSeq, rPendingGen, rDelivered,
        crashes
       >>

-----------------------------------------------------------------------------
(* 4. Process Crash Action *)
-----------------------------------------------------------------------------

\* Full process crash: wipes all volatile state across WAL (uncommitted append +
\* in-memory counter), Query (open SessionGuard, QueryOutputState, SequenceDedup,
\* position_handle), and Reaction (uncheckpointed in-flight state).
\* Durable stores (redb WAL, RocksDB/Garnet index, redb StateStore) survive intact.
ProcessCrash ==
    /\ crashes < MAX_CRASHES
    /\ (qStatus \in {"Running", "AutoResetWiping"} \/ rStatus = "Running")
    /\ crashes' = crashes + 1
    \* WAL reopens from durable redb metadata counter (equals walCommittedMax)
    /\ walHead' = walCommittedMax
    /\ walPendingSeq' = 0
    \* Query loses volatile state & uncommitted SessionGuard
    /\ qSessionActive' = FALSE
    /\ qStagedSeq' = 0
    /\ qMemDedup' = 0
    /\ qMemResultSeq' = 0
    /\ qPositionHandle' = 0
    /\ qStatus' = IF qStatus = "Error" THEN "Error" ELSE "Crashed"
    \* Reaction loses uncheckpointed in-flight state (side effect in rDelivered persists!)
    /\ rPendingSeq' = 0
    /\ rPendingGen' = 0
    /\ rStatus' = IF rStatus = "Error" THEN "Error" ELSE "Crashed"
    /\ UNCHANGED <<
        walPersisted, walCommittedMax, walPrunedUpTo,
        qApplied, qSourceCp, qResultSeq, qOutbox, qLiveResults, qGeneration, qConfigMarker,
        rCpSeq, rCpGen, rDelivered, rSyncedBySnapshot
       >>

-----------------------------------------------------------------------------
(* Next-State Relation *)
-----------------------------------------------------------------------------

Next ==
    \/ WalStartAppend
    \/ WalCommitAppend
    \/ WalPrune
    \/ QueryBeginAndStage
    \/ QueryDetectRunningWalGap
    \/ QueryCommit
    \/ QueryRollback
    \/ QueryFinishAutoReset
    \/ QueryRestart
    \/ ReactionDeliverSideEffect
    \/ ReactionCommitCheckpoint
    \/ ReactionRestartOrReconcile
    \/ ProcessCrash

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
(* Safety Invariants *)
-----------------------------------------------------------------------------

TypeOK ==
    /\ walPersisted \subseteq (1..MAX_EVENTS)
    /\ walCommittedMax \in 0..MAX_EVENTS
    /\ walHead \in 0..MAX_EVENTS
    /\ walPrunedUpTo \in 0..MAX_EVENTS
    /\ walPendingSeq \in 0..MAX_EVENTS
    /\ qApplied \subseteq (1..MAX_EVENTS)
    /\ qSourceCp \in 0..MAX_EVENTS
    /\ qResultSeq \in 0..MAX_EVENTS
    /\ qOutbox \subseteq (1..MAX_EVENTS)
    /\ qLiveResults \subseteq (1..MAX_EVENTS)
    /\ qGeneration \in 0..MaxGen
    /\ qConfigMarker \in {"Valid", "ResetInProgress"}
    /\ qSessionActive \in BOOLEAN
    /\ qStagedSeq \in 0..MAX_EVENTS
    /\ qMemDedup \in 0..MAX_EVENTS
    /\ qMemResultSeq \in 0..MAX_EVENTS
    /\ qPositionHandle \in 0..MAX_EVENTS
    /\ qStatus \in {"Running", "Crashed", "AutoResetWiping", "Error"}
    /\ rCpSeq \in 0..MAX_EVENTS
    /\ rCpGen \in 0..MaxGen
    /\ rPendingSeq \in 0..MAX_EVENTS
    /\ rPendingGen \in 0..MaxGen
    /\ rSyncedBySnapshot \in BOOLEAN
    /\ rStatus \in {"Running", "Crashed", "Error"}
    /\ crashes \in 0..MAX_CRASHES

\* 1. WAL monotonicity & retention consistency.
WalConsistency ==
    /\ walHead >= walCommittedMax
    /\ walPrunedUpTo <= walCommittedMax
    /\ \A s \in walPersisted : s > walPrunedUpTo /\ s <= walCommittedMax
    /\ (walPersisted = {}) \/ (walPersisted = (walPrunedUpTo + 1)..walCommittedMax)

\* 2. Query durable stores (index, live results, source checkpoint, result seq, outbox)
\*    are ALWAYS mutually consistent — uncommitted SessionGuard writes never leak.
DurableQueryAtomicity ==
    /\ qLiveResults = qApplied
    /\ Cardinality(qOutbox) <= OUTBOX_CAPACITY
    /\ (qResultSeq = 0) <=> (qOutbox = {})
    /\ (qResultSeq > 0) => (qOutbox = RetainFrom(qResultSeq)..qResultSeq)
    /\ (qSourceCp <= walCommittedMax)
    /\ (qPositionHandle <= qSourceCp)

\* 3. Whenever the query is Running, in-memory QueryOutputState & SequenceDedup
\*    match the persisted durable state.
InMemoryMatchesDurableWhenRunning ==
    (qStatus = "Running") =>
        /\ qConfigMarker = "Valid"
        /\ qMemDedup = qSourceCp
        /\ qMemResultSeq = qResultSeq

\* 4. Under Strict recovery + RejectIncoming WAL, NO WAL gap can ever occur
\*    and NO committed event <= qSourceCp is ever silently skipped.
NoSilentDataLossStrict ==
    (RECOVERY_POLICY = "Strict" /\ CAPACITY_POLICY = "RejectIncoming") =>
        /\ qStatus # "Error"
        /\ qGeneration = 0
        /\ qApplied = 1..qSourceCp
        /\ qResultSeq = qSourceCp
        /\ walPrunedUpTo <= qSourceCp

\* 5. Under Strict recovery (even with OverwriteOldest), if the query has not
\*    failed loudly into Error, no event has been silently skipped.
StrictFailsLoudlyOnGap ==
    (RECOVERY_POLICY = "Strict" /\ qStatus = "Running") =>
        /\ qApplied = 1..qSourceCp
        /\ qResultSeq = qSourceCp

\* 6. Reaction at-least-once guarantee under Strict reaction policy:
\*    the reaction NEVER advances its persisted checkpoint past any result
\*    sequence that wasn't actually delivered externally.
ReactionAtLeastOnceStrict ==
    (REACTION_POLICY = "Strict") =>
        \A s \in 1..rCpSeq : <<rCpGen, s>> \in rDelivered

\* 7. Reaction never commits a checkpoint ahead of the query's persisted result seq
\*    within the same generation.
ReactionNeverAheadOfQuery ==
    (rCpGen = qGeneration) => (rCpSeq <= qResultSeq)

\* 8. Two-phase AutoReset safety: if qConfigMarker is ResetInProgress, the query
\*    is never Serving/Running until the wipe completes cleanly.
ResetInProgressNeverRuns ==
    (qConfigMarker = "ResetInProgress") => (qStatus # "Running")

=============================================================================
