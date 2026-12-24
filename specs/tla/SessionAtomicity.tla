-------------------------- MODULE SessionAtomicity --------------------------
(***************************************************************************)
(* Formal specification of drasi-core's nested SessionControl /            *)
(* SessionGuard contract and Garnet's WriteBuffer (DEL + cleared_keys +    *)
(* hash field updates + MULTI/EXEC commit vs. rollback).                   *)
(*                                                                         *)
(* Models a hash key with multiple fields and proves that buffered reads,  *)
(* nested begin/commit, DEL-then-write (cleared_keys), and rollback refine *)
(* an atomic reference transaction log with read-your-own-writes.          *)
(***************************************************************************)

EXTENDS Integers, Sequences

CONSTANTS
    FIELDS,      \* Set of hash field names, e.g. {"f1", "f2"}
    VALUES,      \* Set of field values, e.g. {"v1", "v2"}
    MAX_DEPTH,   \* Max SessionGuard nesting depth, e.g. 2
    MAX_OPS      \* Max buffered ops in a single transaction, e.g. 3

ABSENT == "ABSENT"

VARIABLES
    db,           \* [FIELDS -> VALUES \cup {ABSENT}]: committed backend state
    depth,        \* 0..MAX_DEPTH: SessionGuard nesting depth
    bufPresent,   \* BOOLEAN: TRUE if WriteBuffer has any entry for the key
    bufDeleted,   \* BOOLEAN: TRUE if current KeyState is Deleted
    bufCleared,   \* BOOLEAN: mirrors WriteBuffer.cleared_keys.contains(key)
    bufFields,    \* [FIELDS -> VALUES \cup {ABSENT, "UNTOUCHED"}]
    opLog         \* Reference sequence of ops since outermost begin()

vars == <<db, depth, bufPresent, bufDeleted, bufCleared, bufFields, opLog>>

\* Reference semantics: apply a single op to a flat key-value map.
ApplyOp(state, op) ==
    CASE op.kind = "SET" -> [state EXCEPT ![op.field] = op.val]
      [] op.kind = "DEL_FIELD" -> [state EXCEPT ![op.field] = ABSENT]
      [] op.kind = "DEL_KEY" -> [f \in FIELDS |-> ABSENT]

RECURSIVE ApplyLog(_, _)
ApplyLog(base, log) ==
    IF Len(log) = 0 THEN base
    ELSE ApplyLog(ApplyOp(base, Head(log)), Tail(log))

\* Garnet WriteBuffer::hash_get semantics (components/indexes/garnet/src/session_state.rs).
BufferHashGet(f) ==
    IF ~bufPresent THEN db[f]
    ELSE IF bufDeleted THEN ABSENT
    ELSE IF bufFields[f] # "UNTOUCHED" THEN bufFields[f]
    ELSE IF bufCleared THEN ABSENT
    ELSE db[f]

\* Garnet WriteBuffer commit flush to Redis MULTI/EXEC pipeline:
\* if cleared_keys contains key -> emit DEL first, then apply field writes/deletes.
FlushBufferToDb ==
    LET afterClear == IF bufCleared THEN [f \in FIELDS |-> ABSENT] ELSE db IN
    IF ~bufPresent THEN afterClear
    ELSE IF bufDeleted THEN [f \in FIELDS |-> ABSENT]
    ELSE [f \in FIELDS |->
            IF bufFields[f] = "UNTOUCHED" THEN afterClear[f]
            ELSE bufFields[f]]

Init ==
    /\ db = [f \in FIELDS |-> ABSENT]
    /\ depth = 0
    /\ bufPresent = FALSE
    /\ bufDeleted = FALSE
    /\ bufCleared = FALSE
    /\ bufFields = [f \in FIELDS |-> "UNTOUCHED"]
    /\ opLog = <<>>

\* SessionControl::begin (outermost creates buffer; nested increments depth)
Begin ==
    /\ depth < MAX_DEPTH
    /\ depth' = depth + 1
    /\ UNCHANGED <<db, bufPresent, bufDeleted, bufCleared, bufFields, opLog>>

\* WriteBuffer::hash_set inside an active session
HashSet(f, v) ==
    /\ depth > 0
    /\ Len(opLog) < MAX_OPS
    /\ bufPresent' = TRUE
    /\ bufDeleted' = FALSE
    /\ bufFields' = IF bufDeleted \/ ~bufPresent
                    THEN [k \in FIELDS |-> IF k = f THEN v ELSE "UNTOUCHED"]
                    ELSE [bufFields EXCEPT ![f] = v]
    /\ opLog' = Append(opLog, [kind |-> "SET", field |-> f, val |-> v])
    /\ UNCHANGED <<db, depth, bufCleared>>

\* WriteBuffer::hash_del inside an active session
HashDel(f) ==
    /\ depth > 0
    /\ Len(opLog) < MAX_OPS
    /\ IF bufDeleted
       THEN \* Deleting a field of an already-DEL'd key is a no-op
            /\ UNCHANGED <<bufPresent, bufDeleted, bufFields>>
       ELSE /\ bufPresent' = TRUE
            /\ bufDeleted' = FALSE
            /\ bufFields' = IF ~bufPresent
                            THEN [k \in FIELDS |-> IF k = f THEN ABSENT ELSE "UNTOUCHED"]
                            ELSE [bufFields EXCEPT ![f] = ABSENT]
    /\ opLog' = Append(opLog, [kind |-> "DEL_FIELD", field |-> f])
    /\ UNCHANGED <<db, depth, bufCleared>>

\* WriteBuffer::delete_key inside an active session (sets KeyState::Deleted and cleared_keys)
DeleteKey ==
    /\ depth > 0
    /\ Len(opLog) < MAX_OPS
    /\ bufPresent' = TRUE
    /\ bufDeleted' = TRUE
    /\ bufCleared' = TRUE
    /\ bufFields' = [f \in FIELDS |-> "UNTOUCHED"]
    /\ opLog' = Append(opLog, [kind |-> "DEL_KEY"])
    /\ UNCHANGED <<db, depth>>

\* SessionControl::commit (nested decrements depth; outermost flushes MULTI/EXEC)
Commit ==
    /\ depth > 0
    /\ IF depth > 1
       THEN /\ depth' = depth - 1
            /\ UNCHANGED <<db, bufPresent, bufDeleted, bufCleared, bufFields, opLog>>
       ELSE /\ db' = FlushBufferToDb
            /\ depth' = 0
            /\ bufPresent' = FALSE
            /\ bufDeleted' = FALSE
            /\ bufCleared' = FALSE
            /\ bufFields' = [f \in FIELDS |-> "UNTOUCHED"]
            /\ opLog' = <<>>

\* SessionControl::rollback (at any depth: aborts entire transaction and resets depth to 0)
Rollback ==
    /\ depth > 0
    /\ depth' = 0
    /\ bufPresent' = FALSE
    /\ bufDeleted' = FALSE
    /\ bufCleared' = FALSE
    /\ bufFields' = [f \in FIELDS |-> "UNTOUCHED"]
    /\ opLog' = <<>>
    /\ UNCHANGED <<db>>

Next ==
    \/ Begin
    \/ (\E f \in FIELDS, v \in VALUES : HashSet(f, v))
    \/ (\E f \in FIELDS : HashDel(f))
    \/ DeleteKey
    \/ Commit
    \/ Rollback

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
(* Safety Invariants *)
-----------------------------------------------------------------------------

\* 1. Depth == 0 iff no buffered state exists (RocksDbSessionState & Garnet invariant)
DepthBufferInvariant ==
    (depth = 0) => (~bufPresent /\ ~bufDeleted /\ ~bufCleared /\ opLog = <<>>)

\* 2. Read-your-own-writes: every BufferHashGet matches the reference opLog applied to db
ReadYourOwnWrites ==
    \A f \in FIELDS : BufferHashGet(f) = ApplyLog(db, opLog)[f]

\* 3. Commit equivalence: flushing the WriteBuffer produces the exact reference final state
CommitMatchesReference ==
    FlushBufferToDb = ApplyLog(db, opLog)

=============================================================================
