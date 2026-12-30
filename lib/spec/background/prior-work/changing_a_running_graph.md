# Changing a running graph while data flows

Source status: **[opened]** = primary page or paper text read; **[search only]** = seen only in search results or a secondary source. Full list at the end.

## 1. When may a component be changed? (quiescence, tranquility, version consistency)

### Takeaway
All three theories answer "change a component only when no in-progress piece of work (a transaction) will see both the old and the new version". They differ in how much they block to make sure of that. The framework must track dependencies; components only need to report or end their transactions.

### Cited Findings
- Quiescence (Kramer and Magee 1990) is a sufficient condition for safe change. A node cannot be quiescent until all transactions started by nodes that depend on it have finished, and every node that might start such a transaction must be blocked until the update ends. It uses static (possible) dependencies, so it is safe but "can be highly disruptive". — [Baresi et al. 2017, summarising Kramer and Magee] [opened]
- Tranquility (Vandewoude et al. 2007) needs less waiting: a component may be changed during a transaction if that transaction has not used it yet, or will not use it again. It assumes a transaction is only a root plus its direct sub-calls. Baresi et al. show a case where this allows an unsafe update (a token made by the old version is checked by the new one). — [Baresi et al. 2017] [opened]
- Version consistency (Ma et al. 2011; Baresi et al. 2017): every distributed transaction must run as if on one version of the system, old or new. The local test is "freeness": component c is free with respect to root transaction T if c hosts no part of T and there is no pair of T-labelled "future" and "past" edges into c (T has either not used c yet, or will not use it again). Updating c while it is free is version consistent (Proposition 2). The framework keeps these future/past edges at run time. — [Baresi et al. 2017] [opened]
- Baresi et al. say version consistency gives the same guarantee as quiescence with less disruption, and that tranquility is enough if there are no multi-level transactions. — [Baresi et al. 2017] [opened]

### Inferences
- In a dataflow graph, the "transaction" is one change (or one batch) moving from source to reaction. "Free" means: no change that has already passed through the old version is still on its way to a part that will meet the new version, or the reverse.
- The original Kramer and Magee wording (a "passive" state, then "quiescent") could not be checked here.

### Gaps
- Original Kramer and Magee 1990 and Vandewoude 2007 papers not opened (paywalled); definitions above come from Baresi et al.'s summary.

## 2. Flink and Google Cloud Dataflow: stop, drain, cancel, update

### Takeaway
Both systems have three exits with clear data rules: **cancel** (drop in-flight data), **stop and keep state** (finish in-flight records, save state, resume later), and **drain** (finish in-flight records and also force all waiting results out, for a permanent end). Upgrades match old state to new operators by stable names, and fail before the switch if they cannot.

### Cited Findings
- Flink `stop` flows the stop signal from sources to sinks: sources send a final checkpoint barrier that triggers a savepoint, then shut down. Without `--drain` in-flight data is still processed. `--drain` sends MAX_WATERMARK before the last barrier so all event-time timers fire (windows flush). Use drain only to end a job for good; draining then resuming "could lead to incorrect results". `cancel` is ungraceful: "any computations will be stopped". — [Flink CLI docs] [opened]
- Flink savepoints map operator ID to operator state. Set `uid()` on every operator; generated IDs change when the program changes. A new stateful operator starts empty. Removing one fails the restore unless `--allowNonRestoredState`, which can attach state to the wrong operator if IDs are not explicit. Parallelism can change on restore. — [Flink savepoints docs] [opened]
- Flink barriers flow with records and never overtake them. A multi-input operator that gets barrier n on one input stops reading that input until barrier n arrives on all inputs, then snapshots and forwards the barrier. Unaligned checkpoints let barriers overtake records; the overtaken records are stored as part of state and replayed first on recovery. Savepoints are always aligned. Skipping alignment gives at-least-once (duplicates after restore). — [Flink stateful stream processing docs] [opened]
- Dataflow **cancel** halts at once, including buffered data; "You might lose in-flight data". **Drain** stops reading new input, keeps workers to finish buffered data, moves the watermark to infinity, closes open windows early (partial results) and fires triggers. A drained job restarted later may fire a partial window again. — [Dataflow: stopping a pipeline] [opened]
- Dataflow **update** carries intermediate state and buffered records to the new job (in-memory caches are lost). A new transform may not apply to records already buffered. A compatibility check runs first: if it fails the old job keeps running; if it passes the old job stops and the new one starts (some downtime). Fails on: renamed/removed steps without a name mapping, added/removed side inputs, incompatible coder change, removing a stateful step, schema field removal or rename. A validate-only mode checks without stopping the old job. — [Dataflow: updating a pipeline] [opened]

### Inferences
- "Stop and keep state" and "drain" are different end states with different promises about in-flight data; a lifecycle model should name both.
- Update safety rests on stable identity for stateful parts plus a check that runs before anything stops.

### Gaps
- Flink rescaling internals (key groups) not opened.

## 3. Kafka Streams and Kafka Connect: moving work between owners

### Takeaway
Kafka's rule is single ownership: a partition must be released by its old owner before a new owner gets it. Cooperative rebalancing keeps everything that is not moving running, and Streams moves stateful work only after the new owner has caught up.

### Cited Findings
- Eager rebalance: every consumer gives up all partitions, so the whole group stops ("stop the world"); this is because a partition "could not be re-assigned before it is revoked". — [KIP-429] [opened]
- Cooperative rebalance (KIP-429): members keep owned partitions while joining. Partitions that must move are left out of the first assignment; the old owner revokes them, which triggers a second rebalance that gives them to the new owner. Invariant: a partition is "revoked by its previous owner before it can be assigned to a new one". Unmoved partitions keep processing during the rebalance; Streams keeps stores open and restoration running. — [KIP-429] [opened]
- KIP-441: a task moves only to an instance that can start "immediately" (lag within `acceptable.recovery.lag`, default 10,000 offsets). The new owner first warms up as a standby copy; the old owner keeps the task until then; periodic "probing" rebalances finish the move. — [KIP-441] [opened]
- KIP-415 brought incremental cooperative rebalancing to Kafka Connect. — [search only]

### Inferences
- A two-step handover (release, then assign) plus "warm before switch" removes the gap where nobody or two owners process the same stream.

### Gaps
- KIP-415 page and task lifecycle callbacks in Connect not opened.

## 4. Research systems that make reconfiguration a normal operation

### Takeaway
Modern designs avoid stopping the world by sending the change as a timestamped message through the data stream, and by changing only the parts it touches.

### Cited Findings
- Chi (Mai et al., VLDB 2018) puts control messages into the data stream, inspired by punctuations. A change from graph G to G* uses a temporary "meta topology" G' = G ∪ G* plus edges from old to new state holders. Operators only in G' − G* shut down after handling the control message; operators only in G' − G start processing data only after handling it. Theorem 1: the operation ends in finite time, and if v→v' is an edge in G or G*, or v's state feeds v', then v completes before v'. "Safe blocking" control operations are equal in meaning to freeze-the-world. — [Chi paper] [opened]
- Megaphone (Hoffmann et al., VLDB 2019): configuration changes are records on a control stream, each with a logical time from which a key group (bin) lives on a new worker. Records wait if their routing for that time is not yet known. A bin moves only when the operator's progress frontier shows all earlier updates are absorbed; its state and pending future records move together and are applied in time order. All-at-once migration matches pause-and-restart and gave >2 s latency spikes and ~30 GiB extra memory; batched/fluid migration peaked near 100 ms. — [Megaphone paper] [opened]
- Noria (Gjengset et al., OSDI 2018) uses "partially-stateful data-flow": state can be dropped and rebuilt on demand, and the dataflow adapts to schema and query changes while online. — [USENIX abstract page] [opened]; details on upqueries and migration steps [search only, not verified].
- Materialize: a read hold "prevents the since of the collection from progressing beyond the hold"; dropping it releases it. — [Materialize ReadHold API doc] [opened]. That the since limits how far back a new reader may start (its "as of") is [search only].

### Gaps
- SEEP (Castro Fernandez et al. 2013) and the Fragkoulis et al. 2024 survey not opened.
- Noria PDF could not be text-extracted.

## 5. Starting a new reader on a live stream: snapshot then live

### Takeaway
Two proven patterns: (a) a consistent cut marked by barriers in the stream (Chandy-Lamport style), or (b) read the snapshot in chunks between two markers in the change log and drop snapshot rows that a log event in that window has already changed.

### Cited Findings
- Flink's snapshot is inspired by Chandy-Lamport: barriers from sources split the stream into "before" and "after" the snapshot; aligned checkpoints give exactly-once. — [Flink docs] [opened]
- DBLog (Andreakis and Papapanagiotou, Netflix 2020) interleaves log events with chunked table selects, keeps processing the log while selecting, uses no locks, and can resume. — [arXiv abstract] [opened]; low/high watermark steps — [search only; Netflix blog returned 403].
- Debezium incremental snapshot: write "window open" signal, read a chunk into a buffer, write "window close". While the window is open, a log event for a key in the buffer removes that key's snapshot row. Remaining rows are sent at window close. Result: full data, at-least-once, but a "read" event is not guaranteed to be the first event a consumer sees for a key; consumers may get deletes for keys they never saw. — [Debezium blog 2021] [opened]
- Kafka KIP-441 warmup is the same idea at task level: restore state from the log, then take over live work only once lag is small. — [KIP-441] [opened]

### Inferences
- The handover needs a marker the reader and the stream agree on; anything else risks a gap or a duplicate. Readers must accept updates/deletes for keys they have not seen, unless the cut is consistent.

### Gaps
- DBLog full algorithm text not verified.

## 6. Markers versus stop-the-world; pause versus stop

### Takeaway
Stop-the-world is simple but costs latency and memory that grow with state. Markers cost alignment waits on multi-input operators but let unaffected parts run. None of the sources opened defines "pause" as its own state with data rules; they define stop-with-state, drain and cancel.

### Cited Findings
- Chi compares synchronous global control (barrier, simple meaning, high latency/overhead) with asynchronous local control (no consistency) and puts itself in between (barrier optional, low overhead). — [Chi] [opened]
- Megaphone measured all-at-once (pause-like) migration costs against fluid migration (see section 4). — [Megaphone] [opened]
- Flink alignment pauses one input of a multi-input operator, not the job. — [Flink docs] [opened]
- Dataflow drain keeps buffered data and finishes it; cancel drops it. Flink stop without drain keeps state for a resume; with drain, flushes windows. — [Dataflow, Flink docs] [opened]

### Gaps
- No primary source found defining a reversible "pause" with buffered-data rules.

## Ideas we could borrow

1. **Three named exits for a component, each with a data rule** (Flink, Dataflow): *Cancel* = discard queued input; *Stop* = finish what is queued, save state and position, no flush of waiting results; *Drain* = stop taking input, finish queued data, flush waiting results (watermark to infinity), for permanent removal only. Model "Remove" as Drain then Dispose, "Restart/Replace" as Stop then Start.
2. **Stop flows downstream as a marker** (Flink stop): the source sends a final marker after its last record; each node stops after it has seen the marker on all inputs. Invariant: nothing queued before the marker is lost; nothing after it is processed by the old graph.
3. **Change by marker in the stream, not by global pause** (Chi meta topology): new nodes start processing only after the change marker; old nodes shut down only after it. Invariant (Chi Theorem 1): if v feeds v' in old or new graph, v finishes the change before v'.
4. **Change takes effect at a logical time** (Megaphone): every reconfiguration carries a time; records before it go to the old owner, after it to the new; state moves only when the old owner's progress shows it has absorbed everything before that time. Move one piece at a time to bound memory and latency.
5. **Single owner per connection; release before assign** (KIP-429). Model: a pipe has at most one consumer; a replaced consumer must release before the new one attaches. Only connections that change are touched.
6. **Warm before switch** (KIP-441): the replacement builds state as a shadow; the old one keeps serving until the new one's lag is under a bound.
7. **Stable identity plus a pre-check for update in place** (Flink UIDs, Dataflow compatibility check): state is keyed by a stable component ID; an update that cannot map all state fails before the old version stops; old version keeps running on failure.
8. **Snapshot-to-live handover with a window** (Debezium, DBLog): open marker, read snapshot chunk, close marker; a live change inside the window wins over the snapshot row. Document that readers may see updates/deletes for keys not yet seen.
9. **History holds for new readers** (Materialize read holds): a subscriber's start point holds back compaction of a source's history; releasing the hold allows compaction. Invariant: a reader's start point is never older than the retained history.
10. **Freeness as the update test** (version consistency): change a component only when no in-flight change has passed through it and will still pass through something that depends on its version.

### Sources
- Baresi, Ghezzi, Ma, Panzica La Manna, "Efficient Dynamic Updates of Distributed Components Through Version Consistency", IEEE TSE 43(4), 2017 — https://re.public.polimi.it/bitstream/11311/1031379/2/11311-1031379_Baresi.pdf [opened]
- Ma, Baresi, Ghezzi, Panzica La Manna, Lu, "Version-consistent dynamic reconfiguration...", ESEC/FSE 2011 — https://bibtex.github.io/ESEC-FSE-2011-MaBGML.html [search only]
- Kramer, Magee, "The Evolving Philosophers Problem", IEEE TSE 16(11), 1990 — cited via Baresi et al. [not opened]
- Vandewoude, Ebraert, Berbers, D'Hondt, "Tranquility...", IEEE TSE 33(12), 2007 — cited via Baresi et al. [not opened]
- Apache Flink, "Command-Line Interface", 2025 — https://nightlies.apache.org/flink/flink-docs-stable/docs/deployment/cli/ [opened]
- Apache Flink, "Savepoints" — https://nightlies.apache.org/flink/flink-docs-stable/docs/ops/state/savepoints/ [opened]
- Apache Flink, "Stateful Stream Processing" — https://nightlies.apache.org/flink/flink-docs-stable/docs/concepts/stateful-stream-processing/ [opened]
- Google Cloud, "Stop a running Dataflow pipeline" — https://docs.cloud.google.com/dataflow/docs/guides/stopping-a-pipeline [opened]
- Google Cloud, "Update an existing pipeline" — https://docs.cloud.google.com/dataflow/docs/guides/updating-a-pipeline [opened]
- Apache Kafka, "KIP-429: Kafka Consumer Incremental Rebalance Protocol", 2019 — https://cwiki.apache.org/confluence/display/KAFKA/KIP-429%3A+Kafka+Consumer+Incremental+Rebalance+Protocol [opened]
- Apache Kafka, "KIP-441: Smooth Scaling Out for Kafka Streams", 2019 — https://cwiki.apache.org/confluence/display/KAFKA/KIP-441%3A+Smooth+Scaling+Out+for+Kafka+Streams [opened]
- Mai et al. (Imperial College London, Microsoft), "Chi: A Scalable and Programmable Control Plane for Distributed Stream Processing Systems", VLDB 2018 — https://www.vldb.org/pvldb/vol11/p1303-mai.pdf [opened]
- Hoffmann, Lattuada, McSherry, Kalavri, Liagouris, Roscoe, "Megaphone", VLDB 2019 — https://arxiv.org/html/1812.01371 [opened]
- Gjengset et al., "Noria: dynamic, partially-stateful data-flow for high-performance web applications", OSDI 2018 — https://www.usenix.org/conference/osdi18/presentation/gjengset [opened, abstract only]
- Materialize, `ReadHold` API docs — https://dev.materialize.com/api/rust/mz_storage_types/read_holds/struct.ReadHold.html [opened]
- Andreakis, Papapanagiotou (Netflix), "DBLog: A Watermark Based Change-Data-Capture Framework", 2020 — https://arxiv.org/abs/2010.12597 [opened, abstract only]
- Debezium, "Incremental Snapshots in Debezium", 2021 — https://debezium.io/blog/2021/10/07/incremental-snapshots/ [opened]
