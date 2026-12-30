# Components connected to outside systems the framework cannot control

Source status: **opened** = I read the primary text. **not opened** = I did not read it in this session, so the claim comes from background knowledge and must be checked before anyone relies on it.

## 1. Rollback-recovery: the "outside world process" and output commit

### Takeaway
The standard model treats the outside world as one special process that never fails, keeps no state and never rolls back. Two rules follow from this. Before output is released to the outside world, the state that produced it must be recoverable. Input from the outside world must be logged before it is processed, because the outside world may not be able to send it again.

### Cited Findings
- The outside world "consists of all input and output devices that cannot roll back". Examples: a printer, and an ATM that has already given out cash. — [Elnozahy, Alvisi, Wang, Johnson, "A Survey of Rollback-Recovery Protocols in Message-Passing Systems", ACM Computing Surveys 2002, §1 and §2.3](https://www.cs.utexas.edu/~lorenzo/papers/SurveyFinal.pdf) (opened)
- The outside world is modelled as a special process that "cannot fail", "cannot maintain state or participate in the recovery protocol", and "cannot roll back". It is called the "outside world process" (OWP). — same, §2.3
- Output commit: "before sending a message (output) to OWP, the system must ensure that the state from which the message is sent will be recovered despite any future failure". The name comes from Strom and Yemini 1985. — same, §2.3
- Input: messages from the outside world "may not be reproducible during recovery". The common approach is to "save each input message on stable storage before allowing the application program to process it". — same, §2.3
- A recovered state does not have to be the state that existed before the failure. It must be one that "could have occurred … in a failure-free, correct execution", and it must be consistent with the interactions the system had with the outside world. — same, §2.2
- The cost of these rules is measured in two ways: how long output is held back or input waits, and how much the system slows down. Pessimistic logging blocks until each nondeterministic event is stable, which makes output commit simple. Optimistic logging gives "slower output commit". — same, §1 and §4

### Inferences
- In a source, reading a change and recording its position is "input logging". When the outside log can replay from a recorded position, the outside system does that logging for you and the framework only stores the position. When it cannot replay (webhooks, push feeds), the framework or the plugin must make the input durable before acknowledging it.
- A reaction's call to an outside system is "output to the OWP". The graph cannot make that output exactly-once by itself. It can only make sure the state that led to it is recoverable, and pass on a stable identity so the receiver can drop duplicates.

### Gaps
- The survey assumes the OWP never fails. Our outside systems do fail and do forget (log trimming). The survey gives no rules for that case. The Debezium material in section 6 covers it.

## 2. End-to-end argument

### Takeaway
Delivery guarantees, duplicate suppression and acknowledgements can be "completely and correctly" provided only by the end points. Lower layers, such as ports and pipes, can only make them cheaper or more frequent.

### Cited Findings
- The rule: such a function "can completely and correctly be implemented only with the knowledge and help of the application standing at the end points". An "incomplete version" in the lower layer "may be useful as a performance enhancement". — [Saltzer, Reed, Clark, "End-to-End Arguments in System Design", ACM TOCS 1984](https://web.mit.edu/Saltzer/www/publications/endtoend/endtoend.pdf) (opened)
- Acknowledgement: knowing that a message was delivered "is not very important". The application needs to know "whether or not the target host acted on the message". The real acknowledgement can come only from the target application: "I did it" or "I didn't". — same
- Duplicates: even if the network removes its own duplicates, the application makes new ones in its own retry logic, and these "look like different messages". The paper adds that "reliable detection of a system crash is problematical: the problem may just be a lost or long-delayed acknowledgement". — same

### Inferences
- Pipes can give ordered, deduplicated, at-least-once delivery inside the graph. That is a useful performance aid. The guarantee to the outside world still depends on whether the outside system can say "I did it" (a transactional or keyed write) or can drop duplicates (idempotent writes).

### Gaps
- None for this scope.

## 3. Idempotence, idempotency keys, outbox and sagas

### Takeaway
When an outcome is unknown (a timeout, or an answer that was lost), the standard fix is to retry with a stable request identity, and to have the receiver remember which identities it has already processed.

### Cited Findings
- Stripe: the client makes up a unique key. The server "saves the status code and body of the first request" made with that key, and a retry with the same key returns the saved response, including a 500 error. Keys are removed after at least 24 hours, so a retry after that runs as a new request. A retry that sends different parameters gets an error. No result is saved if validation fails or if the request clashes with one that is still running. — [Stripe, "Idempotent requests", API docs, current](https://docs.stripe.com/api/idempotent_requests) (opened)
- Kafka's idempotent producer: the broker keeps a sequence number for each producer and partition, and accepts a write only if its number is exactly one more than the last one. A lower number is a duplicate and is ignored. A higher number means messages were lost, and that is fatal. Without a transactional id, this protection lasts only for one producer session. — [Apache Kafka, KIP-98 "Exactly Once Delivery and Transactional Messaging", 2017](https://cwiki.apache.org/confluence/display/KAFKA/KIP-98+-+Exactly+Once+Delivery+and+Transactional+Messaging) (opened)
- Helland: messages may arrive more than once, and the receiver must treat retries as idempotent. "Substantive" behaviour must not change, but side effects such as logging may. — [Helland, "Idempotence Is Not a Medical Condition", ACM Queue 2012](https://queue.acm.org/detail.cfm?id=2187821) (not opened: the page returned HTTP 403). The related paper is [Helland, "Life Beyond Distributed Transactions", CIDR 2007](https://www.cidrdb.org/cidr2007/papers/cidr07p15.pdf) (not opened).
- Sagas: a long transaction is split into steps, and each step has a compensating step. Recovery either runs compensations backward or keeps going forward. — [Garcia-Molina and Salem, "Sagas", SIGMOD 1987](https://dl.acm.org/doi/10.1145/38713.38742) (not opened)
- Transactional outbox: the state change and an "outbox" row are written in one local transaction, and a relay publishes the outbox at least once. — [Richardson, microservices.io "Transactional outbox"](https://microservices.io/patterns/data/transactional-outbox.html) (not opened)

### Inferences
- Stripe's limits apply to any key scheme. Keys expire, so retries must happen within a window. Keys must be tied to fixed parameters. A request that is still running is not yet deduplicated. A framework that promises "safe retry" must state these limits.

### Gaps
- I could not open Helland's texts to quote them directly.

## 4. Fencing a stale owner

### Takeaway
A lease alone cannot stop a paused old owner from writing. Fencing works only if the outside system itself checks a number that always goes up and rejects lower numbers.

### Cited Findings
- A process can pause after its lease has expired (because of GC, page faults or network delay). Checking the lease just before writing does not help, because the pause can happen between the check and the write. — [Kleppmann, "How to do distributed locking", 2016](https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html) (opened)
- The fix is a fencing token that grows each time the lock is taken. The storage system remembers the highest token it has seen and rejects lower ones. This "requires the storage server to take an active role in checking tokens". Redlock cannot do this because it has no counter that always goes up. — same
- Kafka: `initTransactions()` raises the producer epoch for a transactional id. It aborts or finishes any transaction that was still open, and it keeps "exactly one active producer". The brokers and coordinator then reject old epochs with `InvalidProducerEpoch`. — [KIP-98](https://cwiki.apache.org/confluence/display/KAFKA/KIP-98+-+Exactly+Once+Delivery+and+Transactional+Messaging) (opened)

### Inferences
- When the graph replaces or restarts a component, an earlier instance may still be running (for example after a task timeout or a hung stop). Writes from that instance can be blocked only if the outside system accepts an epoch or token, or if a conditional write does the same job. Otherwise the framework should state "possible overlap of two instances" as an allowed behaviour.

### Gaps
- None.

## 5. Crash-only software

### Takeaway
Make stop the same as crash, and start the same as recover. Then recovery is the only path, and it is tested every day.

### Cited Findings
- "a crash-only system is defined by the equations stop=crash and start=recover". — [Candea and Fox, "Crash-Only Software", HotOS IX 2003](https://www.usenix.org/legacy/events/hotos03/tech/full_papers/candea/candea_html/) (opened)
- What the components must do: keep important state in dedicated state stores, which must themselves be crash-only. Give every interaction a timeout. Lease every resource. Make requests "entirely self-describing", with a flag saying whether they are idempotent and a time-to-live. A failed idempotent step can be re-sent. A step that is not idempotent needs rollback, compensation, or a tolerance of inconsistency. — same

### Inferences
- A graceful `stop` can be treated as an optimisation, for example a final flush or a position commit. Correctness must not depend on it. In a model, `stop` and `crash` should lead to the same set of allowed outside-world states.

### Gaps
- None.

## 6. Reading from a moving outside system: Debezium and Kafka Connect

### Takeaway
The framework owns the stored position. The connector emits each record together with its position. The position is committed only after the record is safely downstream. The outside system keeps history for the reader, but only for a limited time, and losing that history has to be detected and handled.

### Cited Findings
- Debezium starts with a snapshot and then streams "from the exact point at which the snapshot was made". The offset is the log position (LSN), and Kafka Connect stores it. After a restart, it "continues reading the WAL where it last left off". If it stops during a snapshot, the snapshot starts again. — [Debezium, "PostgreSQL connector" reference docs, current](https://debezium.io/documentation/reference/stable/connectors/postgresql.html) (opened)
- Trimmed history: PostgreSQL "normally purges" WAL. The `when_needed` mode takes a new snapshot when "a previously recorded offset specifies a log position that is not available on the server". If the replication slot is lost, the connector "skips any existing change events", which "can lead to silent data loss". — same
- While the connector is down, the database keeps working and holds the log for it: slots "retain all WAL entries … even during Debezium outages", so disk use grows. Heartbeats (`heartbeat.interval.ms`, `heartbeat.action.query`) move the confirmed position forward when only unrelated tables change, so the WAL can be freed. — same
- Kafka Connect sink contract: `put()` writes or batches records. If it returns before the write is done, the task must use `flush()` or `preCommit()` so that offsets are committed only for records already written. By default, `preCommit` calls `flush` and treats every current offset as safe. Returning an empty map turns off framework-managed commits. A `RetriableException` makes the framework retry the same batch, and any other exception stops the task. `open` and `close` mark when the task owns partitions, and the task owns them alone until `close`. — [Apache Kafka, `SinkTask` Javadoc 3.9](https://kafka.apache.org/39/javadoc/org/apache/kafka/connect/sink/SinkTask.html) (opened)
- Kafka Connect error tolerance (`errors.tolerance=none|all`, `errors.retry.timeout`, `errors.deadletterqueue.topic.name`) and exactly-once source support (`exactly.once.support`, KIP-618). — [Apache Kafka documentation, Connect section](https://kafka.apache.org/documentation/#connect) (not opened: the page was a redirect stub)

### Inferences
- Sources can be in three states: "resumable" (the position is still kept upstream), "position lost" (the reader must take a new snapshot or report a gap), and "never replayable". Debezium shows that missing the "position lost" check causes silent data loss.
- A paused source has a cost outside the framework (WAL kept, disk growing). Pause is not free for the outside world. A model should let the outside system trim history at any time, unless the plugin declares a retention guarantee.

### Gaps
- Exact Kafka Connect error-tolerance and DLQ wording was not read.

## 7. Durable execution

### Takeaway
Calls to the outside world (activities) run at least once. The framework handles timeouts, retries and progress checks, and the author must make the calls idempotent.

### Cited Findings
- Temporal: Start-To-Close limits each attempt, and the docs say "We recommend always setting this timeout". Schedule-To-Close limits the whole execution. The Heartbeat Timeout fails an attempt that stops sending heartbeats. Cancellation reaches an activity only through a heartbeat. By default retries have no attempt limit. After a timeout, "The Temporal Service doesn't stop the Activity code that's running on the Worker", so two attempts can run at once. Hence: "Make Activities idempotent". — [Temporal, "Detecting Activity failures", docs, current](https://docs.temporal.io/encyclopedia/detecting-activity-failures) (opened)
- Durable Functions: deterministic orchestrations are replayed from a history log. — [Burckhardt et al., "Durable Functions: Semantics for Stateful Serverless", OOPSLA 2021](https://dl.acm.org/doi/10.1145/3485510) (not opened)
- AMBROSIA: inputs are logged and replayed so that application code can ignore failures ("virtual resiliency"). — [Goldstein et al., VLDB 2020](https://www.vldb.org/pvldb/vol13/p588-goldstein.pdf) (not opened)

### Inferences
- Temporal shows that a timeout does not stop work in progress. If the graph cancels a component that is calling an outside system, the model must allow that call to finish later.

### Gaps
- I did not read the Durable Functions or AMBROSIA papers.

## 8. Formal treatment of an uncontrolled environment

### Takeaway
Write the environment assumption as a safety property ("the environment never does X"). The component's guarantee must hold one step longer than the assumption holds. Liveness that depends on the environment is written as "if the environment is fair, then the component makes progress".

### Cited Findings
- `E -+> M` means that M holds whenever E holds, and that M keeps holding for one more state after E holds: "M holds at least one step longer than E does". — [Abadi and Lamport, "Conjoining Specifications", ACM TOPLAS 17(3) 1995, §3.5.3](https://microsoft.com/en-us/research/uploads/prod/2016/12/Conjoining-Specifications.pdf) (opened)
- "A system does not control its environment, so it cannot predict what the environment will do". So `E ⇒ M` and `E -+> M` allow the same implementations, and `-+>` is used because it gives simpler composition rules. — same, §3.5
- Composition is "easiest when assumptions are safety properties". In practice, the authors write "the environment assumption as a safety property and the system's fairness guarantee as the conjunction of properties EL ⇒ WF(A)", where EL is an environment fairness assumption. — same, §2.2 and §3.5
- Related papers: [Abadi and Lamport, "Open Systems in TLA", PODC 1994](https://microsoft.com/en-us/research/uploads/prod/2016/12/Open-Systems-in-TLA.pdf) (search result only); [Abadi and Lamport, "Composing Specifications", 1993](https://microsoft.com/en-us/research/uploads/prod/2016/12/Composing-Specifications.pdf) (search result only).
- I/O automata are "input-enabled": every input action is enabled in every state, so a component cannot refuse input from its environment. — [Lynch and Tuttle, "An Introduction to Input/Output Automata", CWI Quarterly 1989](https://groups.csail.mit.edu/tds/papers/Lynch/CWI89.pdf) (not opened). Interface automata drop input-enabledness and take an optimistic view of compatibility: two components fit together if some environment exists in which they work. — [de Alfaro and Henzinger, "Interface Automata", FSE 2001](https://dl.acm.org/doi/10.1145/503209.503226) (not opened)

### Inferences
- In Quint: model each outside system as its own state machine with nondeterministic actions (write, trim, fail, recover, accept-but-lose-reply). Make these actions always enabled, as in I/O automata, so the graph cannot stop them. Put limits on the outside system (for example "it never trims past the declared retention") as safety properties of those actions. Put fairness only on the outside system's progress (for example "a failed system eventually recovers"), and state graph liveness as "outside system fairness ⇒ graph progress".

### Gaps
- I/O automata and interface automata claims were not checked against the papers.

## 9. Stalled versus failed

### Takeaway
I found no rule that can tell "slow" apart from "dead" in a reliable way. Frameworks pick a timeout, treat "dead" as an assumption, and make the work safe to retry.

### Cited Findings
- Saltzer et al. state this limit directly (section 2 above). Temporal splits the decision into a per-attempt timeout, a heartbeat timeout and an overall timeout (section 7 above).
- Kubernetes: a failed liveness probe restarts the container, and a failed readiness probe takes it out of traffic without restarting it. — [Kubernetes docs, "Liveness, Readiness, and Startup Probes"](https://kubernetes.io/docs/concepts/configuration/liveness-readiness-startup-probes/) (not opened). Circuit breakers (closed, open, half-open) stop calls to an outside system that keeps failing. — [Fowler, "CircuitBreaker", 2014](https://martinfowler.com/bliki/CircuitBreaker.html) (not opened)

### Inferences
- There are two separate questions. Should we send it more work? That is readiness, or a circuit breaker. Should we restart it? That is liveness. A third question is what happens to work already in hand. The sources agree: assume it may finish later, and make sure it is safe to retry.

### Gaps
- Kubernetes and circuit-breaker details were not opened.

## Ideas we could borrow

**(a) Menu of outside-system properties a plugin declares**
- Source side:
  - `replayable(position, retention)`: the outside system can resend everything after a stored position, for a stated time (Debezium and WAL).
  - `snapshot_capable`: the source can rebuild current state when the position is lost (Debezium `when_needed`).
  - `push_only` (not replayable): an input-logging case (Elnozahy §2.3).
- Sink side:
  - `idempotent_by_key`, with the key's lifetime (Stripe, KIP-98 sequence numbers).
  - `transactional_with_offset`: the write and the position are stored atomically (Kafka exactly-once).
  - `fenceable(epoch)`: the outside system rejects a stale owner (Kleppmann, KIP-98).
  - `compensatable`: the step can be undone (sagas).
  - `none`: at most best-effort.

**(b) What the framework can guarantee for each**
- `replayable`: no loss within the retention window. Duplicates are possible after a crash, because the position is committed after the record goes downstream (SinkTask `preCommit`). If the position is lost, the framework must report it or take a new snapshot, never skip silently (Debezium).
- `push_only`: no loss only if the framework stores the input durably before acknowledging it (output and input rules, Elnozahy).
- `idempotent_by_key`: effectively-once, if the framework supplies a stable key for each logical output and retries within the key lifetime (Stripe).
- `transactional_with_offset`: exactly-once for that sink.
- `fenceable`: no writes from a replaced instance. Without fencing, the framework must state that two instances may overlap (Temporal: timed-out attempts keep running).
- `none`: at-least-once or at-most-once, chosen by the plugin. Uncertain outcomes are reported to the user, not hidden (end-to-end argument).
- For all of these: stop = crash (Candea and Fox). A graceful stop only shortens the replay.

**(c) How to model the outside world in Quint**
- One process per outside system, in the role of the OWP. It never rolls back. Its actions (append, trim, fail, recover, accept-and-lose-reply, apply-late) are always enabled, as in I/O automata.
- State the declared properties as safety limits on those actions, for example "trim never goes past the retention period" (Abadi and Lamport: assumptions as safety).
- Write each component's guarantee as `E -+> M`, and graph liveness as `EnvFairness ⇒ WF(graph actions)` (Conjoining Specifications §3.5).
- Check output commit as an invariant: every output the outside system has seen comes from a state that recovery can rebuild (Elnozahy §2.3).
