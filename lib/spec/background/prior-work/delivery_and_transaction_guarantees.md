# Delivery and transaction guarantees across a graph of independently written operators

Source list (marked "opened" = primary text read; "search result only" = not read):
- [S1] Carbone, Fóra, Ewen, Haridi, Tzoumas, "Lightweight Asynchronous Snapshots for Distributed Dataflows", arXiv 2015 — https://arxiv.org/abs/1506.08603 — opened
- [S2] Nowojski, Winters (Apache Flink), "An Overview of End-to-End Exactly-Once Processing in Apache Flink", 2018 — https://flink.apache.org/2018/02/28/an-overview-of-end-to-end-exactly-once-processing-in-apache-flink-with-apache-kafka-too/ — opened
- [S3] Apache Flink docs, "Checkpointing under backpressure" (current) — https://nightlies.apache.org/flink/flink-docs-stable/docs/ops/state/checkpointing_under_backpressure/ — opened
- [S4] Apache Flink, FLIP-27 "Refactor Source Interface" — https://cwiki.apache.org/confluence/display/FLINK/FLIP-27%3A+Refactor+Source+Interface — opened
- [S5] Apache Flink, FLIP-191 (Sink V2 interfaces) — https://cwiki.apache.org/confluence/display/FLINK/FLIP-191%3A+Extend+unified+Sink+interface+to+support+small+file+compaction — opened
- [S6] Apache Flink Javadoc, `sink2.Committer` — https://nightlies.apache.org/flink/flink-docs-stable/api/java/org/apache/flink/api/connector/sink2/Committer.html — opened
- [S7] Apache Kafka, KIP-98 "Exactly Once Delivery and Transactional Messaging", 2017 — https://cwiki.apache.org/confluence/display/KAFKA/KIP-98+-+Exactly+Once+Delivery+and+Transactional+Messaging — opened
- [S8] Apache Kafka, KIP-447 "Producer scalability for exactly once semantics" — https://cwiki.apache.org/confluence/display/KAFKA/KIP-447%3A+Producer+scalability+for+exactly+once+semantics — opened
- [S9] Apache Kafka, KIP-618 "Exactly-Once Support for Source Connectors" — https://cwiki.apache.org/confluence/display/KAFKA/KIP-618%3A+Exactly-Once+Support+for+Source+Connectors — opened
- [S10] Akidau et al. (Google), "MillWheel: Fault-Tolerant Stream Processing at Internet Scale", PVLDB 6(11), 2013 — https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf — opened
- [S11] Jacques-Silva et al. (IBM), "Consistent Regions: Guaranteed Tuple Processing in IBM Streams", PVLDB 9(13), 2016 — https://doi.org/10.14778/3007263.3007272 — search result only (PDF not retrievable)
- [S12] Isard, Abadi, "Falkirk Wheel: Rollback Recovery for Dataflow Systems", arXiv 2015 — https://arxiv.org/abs/1503.08877 — opened
- [S13] Apache Spark, Structured Streaming "Getting started: Fault Tolerance Semantics" and "APIs on DataFrames" (current docs) — https://spark.apache.org/docs/latest/streaming/getting-started.html ; https://spark.apache.org/docs/latest/streaming/apis-on-dataframes-and-datasets.html — opened
- [S14] Meehan et al., "S-Store: Streaming Meets Transaction Processing", PVLDB 8(13), 2015 — https://www.vldb.org/pvldb/vol8/p2134-meehan.pdf — opened
- [S15] Zhang, Soto, Markl, "A Survey on Transactional Stream Processing", VLDB Journal 33, 2024 (arXiv 2208.09827) — https://arxiv.org/abs/2208.09827 — search result only
- [S16] Fragkoulis, Carbone, Kalavri, Katsifodimos, "A Survey on the Evolution of Stream Processing Systems", VLDB Journal 2024 (arXiv 2008.00842) — https://arxiv.org/abs/2008.00842 — opened

## Flink: barrier snapshots, two-phase-commit sinks, source contract

### Takeaway
The framework owns consistency of state (barriers + snapshots + source rewind). Exactly-once *output* is pushed to sink authors, who must stage output per checkpoint and make commit idempotent; the framework only decides *when* to commit.

### Cited Findings
- ABS rule (acyclic): a non-source task that gets a barrier on one input blocks that input until barriers arrive on all inputs; then it snapshots its state, broadcasts the barrier on all outputs, and unblocks. Sources snapshot their position then broadcast the barrier. — [S1](https://arxiv.org/abs/1506.08603)
- Channel assumptions: channels are quasi-reliable, FIFO, and can be blocked/unblocked (blocked = buffered, not delivered). — [S1](https://arxiv.org/abs/1506.08603)
- Cycles: back-edges are found; records arriving on back-edges during a snapshot are written to a "backup log" that becomes part of the snapshot. Snapshot = task states + only back-edge records in transit. — [S1](https://arxiv.org/abs/1506.08603)
- Recovery: each task loads its state from the snapshot, replays its backup log, and sources rewind; a partial "upstream dependency" recovery is also possible if sources/records carry sequence numbers. — [S1](https://arxiv.org/abs/1506.08603)
- Unaligned checkpoints: barriers overtake buffered data and in-flight buffers are stored as checkpoint state; checkpoint time becomes almost independent of backpressure. A checkpoint can start aligned and switch to unaligned after a timeout. Limits: not supported on pointwise and broadcast connections; watermarks are regenerated after restore, so results that depend on the latest watermark may differ. — [S3](https://nightlies.apache.org/flink/flink-docs-stable/docs/ops/state/checkpointing_under_backpressure/)
- TwoPhaseCommitSinkFunction: author implements `beginTransaction`, `preCommit` (on barrier: flush and close current transaction, open a new one), `commit` (after the JobManager reports the checkpoint complete), `abort`. The pre-committed transaction handle must be saved in checkpoint state; on restore Flink always re-issues commit, so "It is our responsibility to implement a commit in an idempotent way." After a successful pre-commit, the commit must eventually succeed, or data is lost. — [S2](https://flink.apache.org/2018/02/28/an-overview-of-end-to-end-exactly-once-processing-in-apache-flink-with-apache-kafka-too/)
- Sink V2 splits roles: `SinkWriter` (write, flush), `PrecommittingSinkWriter.prepareCommit()` returns committables (order: flush → prepareCommit → snapshotState), a separate `Committer`, and a committable serializer. Committables carry checkpoint id and subtask; post-commit steps must be idempotent because committables may be replayed. — [S5](https://cwiki.apache.org/confluence/display/FLINK/FLIP-191%3A+Extend+unified+Sink+interface+to+support+small+file+compaction)
- `Committer.commit`: "A commit must be idempotent"; some committables may already be committed after a failure, and the author signals this with `signalAlreadyCommitted()`. — [S6](https://nightlies.apache.org/flink/flink-docs-stable/api/java/org/apache/flink/api/connector/sink2/Committer.html)
- FLIP-27 source: a single `SplitEnumerator` discovers/assigns splits; parallel `SourceReader`s read them. A split is both the unit of work and the unit of reader state ("assign" and "restore" look the same). Reader `snapshotState()` returns splits + positions; on reader failure, splits assigned after the last checkpoint go back to the enumerator via `addSplitsBack`. `pollNext` must be non-blocking. The framework checkpoints split assignment, and assignment is aligned with barriers because both travel the same FIFO path. — [S4](https://cwiki.apache.org/confluence/display/FLINK/FLIP-27%3A+Refactor+Source+Interface)

### Inferences
- The source author's minimal contract is: expose position as serialisable state, and be able to resume from a given position (replayable). Everything else (when to snapshot, which splits to reassign) is framework work.

### Gaps
- Exact timing guarantees of Sink V2 commit vs checkpoint completion were not stated on the pages read; known from S2 for the older API only.

## Kafka: idempotent producer, transactions, Streams EOS, Connect

### Takeaway
Kafka makes "consume–transform–produce" atomic by writing the consumer's input offsets into the same transaction as the output records, and stops zombies with a monotonically increasing epoch tied to a stable identity.

### Cited Findings
- Idempotent producer: per (producer id, partition) sequence numbers; broker accepts a batch only if seq = last + 1; lower → duplicate (ignored); higher → out-of-sequence (fatal). Without a stable transactional.id this holds only within one producer session. — [S7](https://cwiki.apache.org/confluence/display/KAFKA/KIP-98+-+Exactly+Once+Delivery+and+Transactional+Messaging)
- Fencing: a stable `transactional.id` survives restarts; each init bumps the epoch; brokers reject stale epochs; init also rolls forward/back the previous instance's open transaction. — [S7](https://cwiki.apache.org/confluence/display/KAFKA/KIP-98+-+Exactly+Once+Delivery+and+Transactional+Messaging)
- `sendOffsetsToTransaction`: offsets are written to the offsets topic as part of the transaction and become visible only on commit; output and input position commit or abort together. Commit is a 2PC: coordinator logs PREPARE, writes COMMIT/ABORT markers to every partition, then logs COMMITTED. `read_committed` consumers only see committed data (up to the Last Stable Offset). Aborted data stays in the log but is skipped. — [S7](https://cwiki.apache.org/confluence/display/KAFKA/KIP-98+-+Exactly+Once+Delivery+and+Transactional+Messaging)
- KIP-447: the old Streams design needed one producer per input partition (poor scaling). Now the consumer group generation is passed with the offsets, so a producer whose generation is stale is fenced. A new owner's offset fetch blocks (`PENDING_TRANSACTION`) until the previous owner's open transaction ends — trading availability for correctness. — [S8](https://cwiki.apache.org/confluence/display/KAFKA/KIP-447%3A+Producer+scalability+for+exactly+once+semantics)
- Connect: the framework owns source offsets; connectors only attach an offset to each `SourceRecord` and resume from the offsets the framework hands back. With KIP-618, records and offsets go into one producer transaction; boundaries are per `poll` (default), per interval, or connector-defined via `TransactionContext`. Connector must declare `exactlyOnceSupport()` (and `canDefineTransactionBoundaries()` if it wants custom boundaries); preflight validation rejects "required" exactly-once if unsupported. The leader fences old task producers before new tasks start. Tracking offsets in `commit`/`commitRecord` rules out exactly-once. — [S9](https://cwiki.apache.org/confluence/display/KAFKA/KIP-618%3A+Exactly-Once+Support+for+Source+Connectors)

### Inferences
- Connect is the clearest example of "framework does it, plugin declares capability": plugin supplies positions + a capability flag; framework owns storage, atomicity, fencing, and configuration validation.

### Gaps
- KIP-129 (original Streams EOS) page was not opened.

## MillWheel: per-record checkpointing and strong productions

### Takeaway
MillWheel makes non-idempotent user code behave idempotently by putting dedup IDs, state change and outgoing records into one atomic write per key, then retrying delivery until ACK.

### Cited Findings
- Per input record the framework: (1) checks dedup data and drops duplicates; (2) runs user code, producing pending state/timer/output changes; (3) commits them to the backing store; (4) ACKs the sender; (5) sends pending outputs. Steps may be batched over several records. — [S10](https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf)
- Every record gets a unique ID at production; the ID is stored in the same atomic write as the state change; a retried duplicate is discarded *and ACKed*. Bloom filter gives a fast "never seen" path. Dedup IDs are garbage-collected once all senders have stopped retrying. — [S10](https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf)
- "Strong productions": outputs are checkpointed in the same atomic write as state, before sending, because user code may be non-deterministic (e.g. wall-clock windows); otherwise a retry could emit a bit-wise different record for the same logical result. — [S10](https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf)
- "Weak productions": for idempotent computations users can disable dedup and/or strong productions; outputs are sent before state is persisted, and stragglers are checkpointed selectively so the upstream can be ACKed. — [S10](https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf)
- External effects: "If external systems are contacted, it is up to the user to ensure that the effects of their code on these systems is idempotent." — [S10](https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf)
- Zombie writers: each write carries a sequencer token; a new worker invalidates old tokens before starting, giving a single writer per key (a lease). Transactions alone cannot give this because a delayed stale write could corrupt a successor's in-memory cache. — [S10](https://www.vldb.org/pvldb/vol6/p1033-akidau.pdf)

### Inferences
- Determinism is the hidden assumption in snapshot/replay designs; strong productions remove it at the cost of persisting every output.

### Gaps
- Cloud Dataflow's later sink rules (e.g. stable IDs before side effects) were not researched here.

## IBM Streams consistent regions

### Takeaway
Guarantees are scoped to an annotated sub-graph ("region"); inside it a Chandy-Lamport variant plus replay gives guaranteed processing.

### Cited Findings
- Developers mark any sub-graph as a consistent region with source annotations; the runtime takes a Chandy-Lamport-style consistent state per region and combines it with data replay. Published PVLDB 9(13), 2016. — [S11](https://doi.org/10.14778/3007263.3007272) (search result only)

### Gaps
- Operator callbacks (drain/checkpoint/reset), source "resettable" rules and region-boundary behaviour could not be read; do not rely on details until the paper is opened.

## Falkirk Wheel: mixed per-operator policies, consistent global rollback

### Takeaway
Give every event a logical time; each operator may checkpoint/log at whatever frontiers it likes; after failure a fixed-point algorithm picks per-operator rollback frontiers that are mutually consistent.

### Cited Findings
- Four regimes can coexist in one graph: ephemeral (no stored state; client retries until the record has flowed through), batch (re-execute), lazy checkpoint, eager checkpoint (persist immediately because results must match delivered output). — [S12](https://arxiv.org/abs/1503.08877)
- A rollback point is a "frontier": a downward-closed set of logical times. Each edge has a projection φ(e) mapping a sender's frontier to the receiver's time domain. — [S12](https://arxiv.org/abs/1503.08877)
- Consistency constraints: (1) don't restore to frontier f if a message with time in f is still waiting on an input (checkpoint f only after all times in f are complete); (2) a downstream operator may not roll back so far it needs messages the upstream has discarded; (3) an operator must roll back far enough that its delivered messages lie within the upstream's restored frontier; (4) similar rules for notifications. Start each operator at its newest available frontier and shrink until a fixed point. The paper says that a separate theory paper proves (by refinement mapping) that a system that obeys the constraints is indistinguishable externally from a failure-free run; the draft's reference list does not name that paper, and it was not read. — [S12](https://arxiv.org/abs/1503.08877)
- Logical times come in two kinds, and both can be mixed in one graph through the edge projection. Sequence numbers: the time of a message is (edge, number), and two times compare only on the same edge. Structured times such as epochs: the time is given at the input and carried on, and a loop adds a counter. An epoch-based operator that keeps no state between epochs and logs nothing need persist nothing and can restore to any frontier asked of it. An operator that logs its sent messages stops a downstream failure from rolling back the operators above it. (Full text read 2026-12-24.) — [S12](https://arxiv.org/abs/1503.08877)

### Inferences
- Directly expressible as a Quint invariant over per-component "restorable positions" and per-edge "discarded/delivered" positions.

## Spark Structured Streaming

### Takeaway
Exactly-once end-to-end = replayable sources with offsets + engine-written offset log + idempotent sinks keyed by batch id.

### Cited Findings
- "Every streaming source is assumed to have offsets... The engine uses checkpointing and write-ahead logs to record the offset range of the data being processed in each trigger. The streaming sinks are designed to be idempotent." — [S13](https://spark.apache.org/docs/latest/streaming/getting-started.html)
- Sink table: file = exactly-once; Kafka and foreach = at-least-once; foreachBatch = "depends"; it gets a unique batch id usable to deduplicate. Socket source is not fault-tolerant because it cannot replay. — [S13](https://spark.apache.org/docs/latest/streaming/apis-on-dataframes-and-datasets.html)

### Gaps
- Pulsar and Pravega transactions were not researched (budget).

## Transactions over streams (S-Store, TSP survey)

### Takeaway
"Transaction" across operators means: each operator step on an atomic batch is ACID, and steps across the DAG run in a defined order per batch.

### Cited Findings
- S-Store guarantees: (1) ACID per transaction; (2) ordered execution for dataflow graphs; (3) exactly-once processing. A streaming transaction runs over "atomic batches" (application-defined by timestamp or count). The dataflow graph is a DAG of stored-procedure transactions; a correct schedule respects both per-stream batch order and the graph's topological order. Nested transactions group several steps into one unit. — [S14](https://www.vldb.org/pvldb/vol8/p2134-meehan.pdf)
- The TSP survey (Zhang, Soto, Markl) reviews transaction models over streams and design choices. — [S15](https://arxiv.org/abs/2208.09827) (search result only)

## Guarantee levels and what a weak link does

### Takeaway
There are four practical levels: at-most-once, at-least-once, exactly-once on state, exactly-once on output. Most modern frameworks give exactly-once on state and hand the output problem to idempotent or transactional sinks.

### Cited Findings
- At-least-once = same results as failure-free run plus duplicates. Exactly-once has two meanings: on state (duplicates during recovery not in state) and on output (same output as failure-free run). Most "exactly-once on state" systems still assume determinism. — [S16](https://arxiv.org/abs/2008.00842)
- The "output commit problem": publish output only when the state that produced it is recoverable, since output cannot be retracted. Also called "precise recovery" and "strong productions". Flink, Spark and Streams give exactly-once on state and outsource output to idempotent sinks. Solutions split into optimistic (send, retract later) and pessimistic (write-ahead, then publish). — [S16](https://arxiv.org/abs/2008.00842)

### Inferences
- End-to-end guarantee = minimum along the path: a non-replayable source caps everything at at-most-once for its data (Spark's socket source [S13]); a non-idempotent, non-transactional sink caps output at at-least-once even with exactly-once state (Spark Kafka/foreach sinks [S13]); an operator with external side effects outside the framework is at-least-once unless the author makes them idempotent ([S10]).

## Ideas we could borrow

### Cited Findings (each idea tied to its source)
- **Barrier rule as a state machine** (S1): per component per checkpoint `Running → Aligning(set of inputs seen) → Snapshotting → Forwarded`. Invariant: a snapshot of checkpoint n reflects exactly the records before barrier n on every input. Unaligned variant (S3): instead of blocking, add in-flight pipe contents to the snapshot — journal pipes already give this for free; broadcast pipes are where Flink forbids it.
- **Pipe contract** (S1): reliable, FIFO, blockable. Make these port/pipe properties the runtime guarantees, not the plugin.
- **Atomic commit triple** (S7, S9, S10): `(input cursor, state delta, outputs/dedup ids)` committed in one write. Invariant: no visible output without the cursor that caused it, and vice versa.
- **Epoch fencing** (S7, S8, S10): every component instance gets an incarnation number at start; the state store / journal rejects writes with an old number. Invariant: at most one live writer per component id. Also block a new instance's start until the old one's open commit is resolved (S8).
- **Dedup by record id** (S10): ids assigned at production, stored with state, duplicates dropped and ACKed; GC after all senders stop retrying.
- **Two-phase sink** (S2, S5, S6): framework calls `prepare(checkpoint)` → stores the returned committable in the checkpoint → calls `commit(committable)` only after the checkpoint is durable, re-calling it after restart. Plugin rule: commit is idempotent and can report "already committed".
- **Split = unit of work and state** (S4): sources expose position per split; "assign" and "restore" are the same call.
- **Capability declaration + preflight** (S9): plugins declare `exactly_once: supported|unsupported` and the graph rejects a configuration that demands more than its weakest component offers.
- **Per-region policies with consistent rollback** (S11, S12): allow ephemeral / replay / checkpointed regions; pick rollback cursors per component using Falkirk's fixed-point constraints.
- **Batch-id handed to the sink** (S13): even a plain sink can reach effectively-once if the framework hands it a stable batch id to dedup on.

### Smallest plugin contract per level (inference from the above)
- At-most-once: nothing. Framework may drop in-flight data on restart.
- At-least-once: source can resume from a framework-stored position (S4, S9, S13); reaction acknowledges only after the outside system confirms.
- Exactly-once state: plus deterministic processing, or state kept only in framework-owned stores captured in the snapshot (S1, S16).
- Exactly-once output (effectively once): plus either (a) idempotent write keyed by framework-provided id/batch id (S13, S10), or (b) `prepare`/idempotent `commit` two-phase interface (S2, S6).

### Gaps
- Pulsar/Pravega transactions, IBM operator API details, KIP-129 and Cloud Dataflow sink rules were not verified.
