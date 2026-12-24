-------------------------- MODULE DurabilityTrace --------------------------
(***************************************************************************)
(* TLA+ Trace Validation module for DurabilityProtocol.                    *)
(*                                                                         *)
(* Reads an NDJSON execution trace emitted by real Rust integration tests  *)
(* (lib-integration-tests/tests/tla_trace_validation.rs) running           *)
(* DrasiLib + RedbWalProvider + RocksDbIndexProvider +                     *)
(* RedbStateStoreProvider, and verifies that EVERY step in the Rust trace  *)
(* is a legal transition of DurabilityProtocol and satisfies all safety    *)
(* invariants.                                                             *)
(*                                                                         *)
(* Usage: pass the trace file path via environment variable JSON=...       *)
(***************************************************************************)

EXTENDS DurabilityProtocol, Json, IOUtils, Sequences, TLC

TraceFile ==
    IF "JSON" \in DOMAIN IOEnv THEN IOEnv.JSON
    ELSE "traces/durability_trace.ndjson"

Trace == ndJsonDeserialize(TraceFile)

VARIABLE l

traceVars == <<vars, l>>

SeqToSet(s) == { s[i] : i \in 1..Len(s) }

TraceInit ==
    /\ Init
    /\ l = 1

\* Match one Rust-emitted trace entry against the exact corresponding
\* DurabilityProtocol action AND assert that the observed Rust storage
\* state matches the spec's primed state.
MatchAction(entry) ==
    CASE entry.action = "WalStartAppend" ->
            /\ WalStartAppend
            /\ walHead' = entry.seq
      [] entry.action = "WalCommitAppend" ->
            /\ WalCommitAppend
            /\ walCommittedMax' = entry.walCommittedMax
            /\ walPersisted' = SeqToSet(entry.walPersisted)
            /\ walPrunedUpTo' = entry.walPrunedUpTo
      [] entry.action = "WalPrune" ->
            /\ WalPrune
            /\ walPrunedUpTo' = entry.pruneSeq
            /\ walPersisted' = SeqToSet(entry.walPersisted)
      [] entry.action = "QueryBeginAndStage" ->
            /\ QueryBeginAndStage
            /\ qStagedSeq' = entry.seq
      [] entry.action = "QueryCommit" ->
            /\ QueryCommit
            /\ qSourceCp' = entry.sourceSeq
            /\ qResultSeq' = entry.resultSeq
            /\ qOutbox' = SeqToSet(entry.outbox)
            /\ qApplied' = SeqToSet(entry.appliedSeqs)
            /\ Cardinality(qLiveResults') = entry.liveCount
      [] entry.action = "QueryRollback" ->
            /\ QueryRollback
            /\ qSourceCp' = entry.sourceCp
            /\ qResultSeq' = entry.resultSeq
            /\ qOutbox' = SeqToSet(entry.outbox)
            /\ qApplied' = SeqToSet(entry.appliedSeqs)
            /\ Cardinality(qLiveResults') = entry.liveCount
      [] entry.action = "QueryDetectRunningWalGap" ->
            /\ QueryDetectRunningWalGap
            /\ qStatus' = entry.status
      [] entry.action = "QueryFinishAutoReset" ->
            /\ QueryFinishAutoReset
            /\ qGeneration' = entry.gen
            /\ qSourceCp' = entry.sourceCp
      [] entry.action = "QueryRestart" ->
            /\ QueryRestart
            /\ qSourceCp' = entry.sourceCp
            /\ qResultSeq' = entry.resultSeq
            /\ qOutbox' = SeqToSet(entry.outbox)
            /\ qApplied' = SeqToSet(entry.appliedSeqs)
            /\ Cardinality(qLiveResults') = entry.liveCount
            /\ qStatus' = entry.status
      [] entry.action = "ReactionDeliverSideEffect" ->
            /\ ReactionDeliverSideEffect
            /\ rPendingSeq' = entry.seq
            /\ rPendingGen' = entry.gen
      [] entry.action = "ReactionAnchorBaseline" ->
            \* Fresh durable reaction anchoring sequence 0 + config_hash in StateStoreProvider.
            \* Strictly requires rCpSeq = 0 so a regression rewinding a non-zero checkpoint fails.
            /\ rStatus = "Running"
            /\ rCpSeq = 0
            /\ rCpGen = entry.gen
            /\ rPendingSeq = 0
            /\ UNCHANGED vars
      [] entry.action = "ReactionCommitCheckpoint" ->
            /\ ReactionCommitCheckpoint
            /\ rCpSeq' = entry.seq
            /\ rCpGen' = entry.gen
      [] entry.action = "ReactionRestartOrReconcile" ->
            /\ ReactionRestartOrReconcile
            /\ rCpSeq' = entry.cpSeq
            /\ rCpGen' = entry.cpGen
            /\ rStatus' = entry.status
      [] entry.action = "ProcessCrash" ->
            /\ ProcessCrash
      [] OTHER ->
            Assert(FALSE, <<"Unknown trace action:", entry.action>>)

\* Advance one step per trace line. If MatchAction(Trace[l]) fails at any
\* line l <= Len(Trace), there is no enabled successor state and TLC
\* immediately reports Deadlock at state l, pinpointing the divergence.
TraceNext ==
    IF l <= Len(Trace)
    THEN /\ MatchAction(Trace[l])
         /\ l' = l + 1
    ELSE UNCHANGED traceVars

TraceSpec == TraceInit /\ [][TraceNext]_traceVars

\* Double-check at completion that every line of the trace was consumed.
TraceAccepted ==
    Assert(TLCGet("stats").distinct = Len(Trace) + 1,
           <<"Trace did not reach end! Distinct states:", TLCGet("stats").distinct,
             "Expected:", Len(Trace) + 1>>)

=============================================================================
