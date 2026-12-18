# Pipe QoS and durable handoffs

[Maintainer's guide](../../lib/docs/computation-graph-maintainers-guide.md) |
[Transactions](transaction-model.md) |
[Managed configuration](managed-configuration.md)

Pipe QoS describes transport acceptance, buffering, replay and completion.
It does not make arbitrary subscriber state or external effects transactional.
Stateful processing uses the query or linear `TransactionModel` body.

Optional `SharedStorageGroup` connects one built-in producer and its outgoing
QoS journals to one actual storage transaction. Ordinary persistent channels
keep their separate transactions and bounded replay receipts. Neither option
makes an external effect transactional.

## Profiles

| Profile | Implementation | Guarantee |
|---|---|---|
| Volatile unicast | `BoundedPipeConfig` | FIFO and backpressure; no crash recovery |
| Volatile broadcast | `BroadcastPipeConfig` | Bounded broadcast with explicit lag policy |
| Blocking multicast | Volatile `QosChannel`, `Backpressure` | One shared journal; slow required subscribers backpressure the producer |
| Lossy multicast | Volatile `QosChannel`, `PruneOldest` | Producer can evict history; lagging subscribers get a gap or explicitly skip |
| Durable multicast/unicast | Persistent `QosChannel` | Atomic acceptance, independent durable subscriber cursors, replay and configured retention |
| Shared producer/output commit | `SharedStorageGroup` plus `QosPipeConfig::with_shared_storage` | Producer input progress, state, retained output and participating journal appends commit together; handling remains separate |

`RetainedPipe` is a lower-level single-subscriber retained transport.
Do not share its one progress cursor across independent subscribers.
Its persistent `IndexedEnvelopeStore` loads and validates retained bytes and
progress on first use. Its default cache keeps the whole window; optional
`IndexedJournalOptions::page_limits` uses bounded reads and a bounded payload
cache instead. Cached state changes only
after a confirmed commit; interrupted writes still require reconstruction.
Reopening with smaller capacity keeps older obligations until the retention
policy permits removing them. Do not mutate the owned journal/checkpoint through
another writer while the store is live.

## Optional journal resource limits

Retained stores and non-shared QoS journals can enforce a count limit and a
full-binary-envelope byte quota together. Use the retained store's
`new_with_byte_budget`/`try_new_with_byte_budget`, or
`QosChannel::volatile_with_byte_budget` and
`QosChannel::persistent_with_options`. `QosJournalOptions` combines `recovery`,
optional `max_bytes`, and optional `page_limits`; omitted options keep the
count-only limit and the eager cache.

Bytes are charged once per journal, not once per subscriber. Backpressure only
prunes handled history; explicit lossy policy can discard obligations and report
gaps. No append partially prunes before discovering a remaining obligation.
An oversized envelope can occupy the window alone. Reopening with a smaller
quota preserves outstanding history and blocks admission until safe pruning.
Client admission charges the complete derived envelope, including new progress
metadata. Binary charges do not depend on the stored JSON representation.

Persistent retained and QoS owners can select positive
`OutboxPageLimits { max_records, max_bytes }`. Page bytes measure the **stored**
record, independently of the binary admission quota. An oversized stored record
is returned alone. Unsupported backends fail explicitly
(`IndexError::NotSupported`). Startup still validates
all history and receipt/progress relationships, but keeps a bounded payload
cache; a retry lookup may scan pages. Optional byte accounting keeps one
size per retained record, and metadata/backend buffers are separate costs.
The memory, RocksDB and Garnet outboxes implement this API. Pages are not
multi-call transactional snapshots; do not bypass journal ownership.

Shared transactional QoS keeps count-based reservations. Use
`SharedStorageGroup::channel_with_page_limits` (or
`QosChannel::shared_with_page_limits`) to bound its payload cache. Full startup
validation and each refill run under the actual group transaction gate; refills
acquire that gate before channel state and capture a delivery before releasing
state, so subscribers cannot repeatedly evict each other's unread pages.
Paging trades additional reads and group transactions for a bounded payload cache.
Cancelling an active shared refill fences the group until cleanup and
reconstruction, just like other interrupted shared transactions.
The `qos` resource entry and a graph definition's `qos` pipe do not expose the
byte quota or page limits (only `maxEntryBytes`, the size of one entry): an
application that needs them constructs the channel itself. No pipe-definition
or stored-envelope format changes are required. See [page and quota boundaries](schemas-ports-pipes.md#journal-byte-budgets-and-bounded-history-pages).

## Explicit recovery configuration

For separate-store journals, hosts can select an explicit
`QosRecoveryOptions::{Disabled, Admission, Replay}` with
`QosChannel::persistent_with_recovery`. Initial metadata and the selected
service are committed together. Reopen validates the mode, identity and bounds
before checking subscriber read positions or trimming history. Changing or omitting a
persisted service rejects without rewriting its metadata. An empty plain
journal may establish a new tracked boundary; existing messages cannot
retroactively acquire admission/replay receipts.

`QosChannel::persistent` requires no mode: a program configures a service
with `enable_admission` or `enable_replay` before the first event, and calls
it again on reconstruction to check the saved settings. The Host SDK resolves
`qos` resource entries with `persistent_with_recovery`, so an omitted setting
cannot silently activate a persisted service. This distinction does not add
work to volatile pipes or to per-message processing.

## Shared producer/output commits

Supply a dedicated, proven persistent `IndexBundle` to
`SharedStorageGroup::new(graph_id, producer_id, indexes)`. Its `resource()` is
the producer's graph-owned `StateStore` resource. The continuous-query, durable
middleware and linear-transaction factories all accept it through their
`indexes` dependency.

Create each outgoing journal with `group.channel(definition, journal_name,
codec, replay_options).await`. Use stable journal names on reconstruction.
Bind the returned channel's `resource()` (purpose `State`) as its own
resource. Each edge names both:

```rust,ignore
let pipe = channel.definition()
    .pipe(journal_resource_id, "subscriber", SubscriptionStart::Earliest)
    .with_shared_storage(group_resource_id);
```

The serialized pipe setting is `shared_storage`. Declaring this dependency on
the pipe as well as the producer keeps resource lifetime and reconciliation
honest. Missing dependencies, another group's resources, untracked producers
and lossy settings reject; matching directory names are not proof.
For graph-owned dependent construction, declare the journal's resource dependency
on that same group. The graph creates the group first and releases it only after
journal cleanup completes. Direct builders use `resource_dependency`; a stored
configuration (`DesiredTopology`) lists it in `resource_dependencies`.

The Host SDK resolves `sharedStorage` and `sharedQos` resource entries.
`sharedStorage` names its producer `component` and a registered host state
store `provider`. `sharedQos` supplies its `channel` settings and
`recovery: {kind: replay, receiptCapacity: 64}` (client admission is refused).
Its single `StateStore` dependency selects the actual group; there is no
second provider open or hidden host cache. The producer still binds that
group as its indexes, and each pipe retains its `shared_storage` setting.
Both resources must be graph-owned. A graph definition cannot declare them.
These entries do not add a plugin-SDK transaction service or migrate existing
standalone storage.

Transaction participants also work inside the host's linear
container. Their state requests use its revocable transaction mailbox,
so shared journal appends need no new ABI or plugin-side storage handle. This
does not give standalone continuous models tracked output.

Before processing, the producer reserves space in all participating journals
in a consistent order. Waiting does not hold a storage transaction, so subscribers
can acknowledge and free capacity. Multicast reserves/appends once, not once per
subscriber. Processing then stages state, input progress, retained output and
the outgoing appends together. Graph forwarding finds those receipts instead
of appending again.

One producer may also have separate-store output branches. Only participating
shared journals join its transaction; separate branches still use retained
output and replay receipts. Interruption can make branches visible at different
times, but reconstruction does not repeat an accepted shared append.

Reconstruction reads journal metadata and events under the same storage gate.
Metadata lives in each journal's private outbox, separate from producer
checkpoints and clearing. Pending acknowledgement or retirement prevents a new
subscriber binding from observing an unfinished progress change.

Quiesce before stopping a healthy producer: its journals can continue draining.
Aborting an active transaction, losing its commit response, or interrupting
committed cache publication fences the **whole group** until cleanup and
reconstruction. Blocked publishers and receivers wake with an error.
Queued storage operations and inspections also fail promptly, without waiting
for the interrupted owner's cleanup or rolling back that owner's work.
External effects still need their own completion/idempotency contract.
Live producer replacement reuses the group after the old instance is released.
Removing drained components does not remove independently declared resources.
Removing a still-referenced owner rejects; explicitly removing an unused owner
fences its remaining journal handles.

There is one processor per group and at most 256 active journals. Current
built-in operations emit at most one batch per journal; a no-output query may
conservatively wait for capacity before discovering it has nothing to emit.
Replay settings cannot silently change on reopen.
There is no automatic standalone-store migration, cross-group transaction,
unbounded receipt history, or general `ExactlyOnce`/`Transactions` capability.
Fast configurations do not allocate these reservations, journals or workers.

## Opt-in operation completion

`DeliveryRunner` supplies one ordered delivery loop for Rust reactions. It uses a
dedicated atomic `IndexBundle` for progress, not another input
journal. Keep the incoming envelope in its lossless upstream pipe until the
runner succeeds.

```rust,ignore
let runner = DeliveryRunner::new(
    DeliveryScope::new(
        construction_scope,
        graph_id,
        subscriber_id, // the reaction's ComponentId
    )?,
    indexes,
    codec,
    DeliveryOptions {
        scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
        max_streams: NonZeroUsize::new(16).unwrap(),
        receipts_per_stream: NonZeroUsize::new(64).unwrap(),
    },
)?;
```

Implement `DeliveryHandler::handle` so success means **the operation completed**,
not that it entered a queue. Call `runner.deliver(&input, &mut handler)` from the
reaction's handling path and propagate failures. Only a reaction actually following this
contract may declare `Handled`. An acceptance-only reaction cannot be upgraded by
wrapping its enqueue call.

For a subscriber whose business state belongs in the graph's storage, instead use
`DeliveryRunner::new_transactional` and implement
`TransactionalDeliveryHandler::handle(&self, item, &TransactionContext)`.
Call `deliver_transactional(&input, &handler)`. The borrowed context is the
transaction-state API, isolated under this subscriber's identity. Its state changes
and the operation's completion record commit in **one actual transaction**.
Do not perform external effects, start nested transactions, use independent writers
or workers, or keep commit-sensitive business state in handler fields. Atomicity is
per operation; this does not make an entire source transaction visible at once.

Callback failure rolls back both state and completion. Only a confirmed rollback
allows retry classification; cancellation and uncertain commit/rollback fence the
owner until cleanup and reconstruction. Rollback failure preserves both the
original callback error and the storage error. A real connected QoS case proves
partial state reconstructs before the remaining operations run and the whole
envelope is acknowledged. Required process exits before and after the actual commit
recover state and completion together.

The handling mode is persisted. External v1 records keep their original shape;
transactional records explicitly identify their mode. Wrong call types,
reconstruction with the opposite mode, and damaged mode metadata reject before
handling. There is no implicit migration between the two.

Before effects, the runner saves the producer identity and exact batch digest.
It handles operations in order and commits the completed prefix after each one.
A failed operation leaves the rest pending, and later input on that same
port/stream cannot skip it. Progress on other ports and streams is
independent. A handled batch retry performs no effects or progress writes.
Empty batches still advance their logical progress. `progress()`
distinguishes the last fully handled sequence from the latest batch and its
completed operation count.

`DeliveryItem::id` is a stable `drasi-delivery-v1-...` key covering construction
scope, graph, subscriber, input port, immediate persistent producer, logical sequence
and operation ordinal. Retry transport IDs/sequences and replacement configuration
under the same subscriber ID do not change it. The runner reuses output replay's
content comparison; only immediate-query post-commit timings are excluded, not
inherited context. Unidentified/volatile producers, query snapshots/skips, changed
payloads, producer changes and expired receipts reject before effects.

`DeliveryItem::position` adds a stable stream key, logical batch sequence,
zero-based operation **vector index** and batch size. The index is not the
operation ordinal, which may be non-contiguous. A destination can retain the last
batch's digest and completed prefix per stream rather than an ever-growing set of
operation keys. It must reject older batches after rollover, not treat them as new.

The stored-procedure reactions implement this contract: each commits an effect and
its format-4 destination cursor in one database transaction (see the
[PostgreSQL reaction design](../../components/reactions/storedproc-postgres/DESIGN.md)).
Other reactions are not upgraded by it.

The separate [HTTP completion service](../../components/network-common/NETWORK.md#opt-in-http-completion-service)
sends a whole batch once and confirms its exact `DeliveryBatchIdentity`, which
includes delivery scope, producer identity, sequence, operation count and canonical
content. The reference endpoint, `HttpDeliveryEndpoint` in the
`drasi-http-delivery-receiver` crate (a library an application hosts beside its
own `DeliveryRunner`, not a plugin), derives that identity independently before
effects and responds only after all operations finish. `runner.batch_identity(&input)` performs
validation/identification without loading or changing progress. HTTP confirmation
does not make an arbitrary handler's effects atomic; the PostgreSQL adapter's
transactional contract remains necessary for once-only database effects.

The runner makes one attempt per operation per `deliver` call; it never
retries or waits. A failed operation returns `DeliveryError::Handling` with
the handler's cause and leaves the rest of the input pending, and delivering
the same input again resumes at that operation. The handler classifies its
failures with `DeliveryFailure` (transient, permanent, or skipped), and the
graph's reaction node retries a transient failure in place with jittered
backoff (200 ms, doubling to at most 30 s, or after a destination's
retry-after hint of at most 600 s) and applies the reaction's declared
permanent-failure policy
(`onPermanentFailure`) to a permanent one. An external handler that settles an
operation as skipped (`DeliveryFailureClass::Skipped`, recorded with the
destination's own progress) advances the ledger past it, and the input is then
reported as a permanent `DeliveryError::Skipped`. An unknown progress commit
fences the owner (`DeliveryRunner::recovery_required`) until cleanup and
reconstruction. Await `shutdown()` before releasing its storage or opening a
replacement.

Limits are 256 port/stream pairs, 1,024 receipts per pair, 4,096 receipts total,
256 bytes per identity segment and four MiB of stored metadata. Reopening with
limits smaller than retained state rejects rather than deleting history.
Receipt expiry rejects old replay instead of treating it as a new effect.

Plugin delivery reactions get this runner from the Host: a reaction whose
factory declares `HostServices::delivery_reaction`
(`DeliveryReactionMode::External` or `Transactional`), such as
`drasi.reaction/http-delivery`, `drasi.reaction/grpc-delivery` and the
stored-procedure reactions, takes `delivery: {maxStreams, receiptsPerStream}`
in a graph definition (a `deliveryReaction` resource entry on its store), and
the Host hands it one operation at a time. An input the reaction declares
at-least-once (the stored-procedure reactions'
`deliveryGuarantee: atLeastOnce`) bypasses the runner: the Host keeps no
ledger for it, the destination cursor removes a redelivery, and a retried
input starts again at its first operation. An external destination can see the
same operation again if it completed before local progress committed. It must
atomically deduplicate the supplied ID with its effect for a once-only claim;
ordinary destinations remain at-least-once. `http-delivery` and
`grpc-delivery` send that ID as `x-drasi-delivery-id`, and their receivers
deduplicate by it: a crash after the destination took an operation and before
the runner recorded it complete repeats that operation once, with the same ID
and content. The reaction standard defines the
[delivery profiles](../../components/reactions/STANDARD.md#delivery-profile)
and the [delivery-failure model](../../components/reactions/STANDARD.md#delivery-failures),
including `onPermanentFailure`; [per-reaction behavior](../../components/reactions/REACTION-INPUT.md#per-reaction-behavior)
lists each reaction's completion.
Other reactions do not construct this runner or
acquire its hashes or progress writes.

An exactly-once input needs a connection that loses nothing the producer's
`replay` cannot restore. Over a lossless in-memory pipe (`bounded`, with or
without `maxBytes`), a continuous model whose output provides `replay` and
feeds a `Handled` reaction's exactly-once input, such as a delivery reaction's,
confirms each output only once the reaction has handled it. After a crash the
producer still holds the output the reaction had not completed, and its replay
sends it again, so the connection stays exactly-once across the crash. The
producer then handles one output at a time, so throughput follows the
reaction's round trip, and a reaction that cannot deliver holds the producer
back at once. A durable `qos` pipe keeps unconfirmed output itself. An
exactly-once input behind a pipe that can drop an entry it accepted
(`broadcast`, or `qos` with `retention: pruneOldest`) is refused at
`reactions.<name>.inputs[i].pipe` [M1.c]: "the connection's pipe can drop
entries it accepted, which no replay restores".

## One append, multiple subscribers

```rust,ignore
let definition = QosChannelDefinition {
    stream: StreamId::try_new("producer/out")?,
    capacity: NonZeroUsize::new(128).unwrap(),
    durable: false,
    retention: RetentionPolicy::Backpressure,
};
let channel = QosChannel::volatile(definition.clone())?;
let resource = ResourceId::try_new("output-channel")?;

// Declare/provide channel.resource() with ResourcePurpose::State.
// Each edge has a distinct subscriber and its own start, but shares the
// producer and resource.
let first = definition.pipe(resource.clone(), "first", SubscriptionStart::Earliest);
let second = definition.pipe(resource, "second", SubscriptionStart::Latest);
```

Connect both configurations from the same producer output. The graph validates
the shared output and distinct subscribers, then calls the channel once per
emission rather than publishing one copy per edge. The event and source-position
metadata are retained together. Each subscriber receives its own one-shot delivery
acknowledgement.

Subscribers are not part of the channel definition. Each edge's pipe names its
subscriber and a `SubscriptionStart`. When the graph binds an edge whose
subscriber has no read position yet, it first creates one (`QosChannel::subscribe`)
from that start, under the channel's state lock and persisted before the bind:
`Earliest` is the oldest retained change, `Latest` the current head, and
`After(n)` an explicit retained position. A start outside the retained history
is refused. An existing position is kept, so a rebind, restart, replacement or
reopen never moves it. Outside a graph, `QosPipeConfig::bind` does the same.

Adding a subscriber therefore adds one read position. It does not change the
definition, the resource recipe or any other edge's pipe, so the producer is
not restarted and the other subscribers keep their pipes, positions and
deliveries. This holds for channels with admission or output replay receipts
too. Admission refuses input while the channel has no unretired subscriber.

A subscriber keeps its position while its component is stopped, rebound,
replaced or not yet constructed, and when a direct graph mutation removes the
component without erasing it (a managed deletion always erases).
Cancellation and failed handling do not release its retention obligation.
Removing the subscriber's edge unsubscribes it: the position is retired after
its binding is cancelled, unless the subscriber's component is removed without
erasure. Subscribing the same name again starts afresh from the new
edge's `SubscriptionStart`. Old binding handles cannot complete deliveries for a
replacement subscriber.

The slowest required subscriber determines when old entries can be evicted under
`Backpressure`. Bounds count envelopes by default; non-shared journals can also
select the binary-byte quota above. Use an appropriate capacity and codec
message limit. No finite buffer promises unlimited ingestion while a
required subscriber remains unavailable.

## Persistent storage

Storage implementations remain external. Obtain an isolated `IndexBundle`
bundle from a `StateStore`, then construct the channel:

```rust,ignore
let mut definition = definition;
definition.durable = true;
// A ComponentId that stays the same across restarts, such as
// drasi_lib::management::resource_owner_id(instance, graph, &resource).
let indexes = provider.create_indexes("my-graph", &channel_owner).await?;
let codec = factories.envelope_codec(NonZeroUsize::new(64 * 1024 * 1024).unwrap())?;
let channel = QosChannel::persistent(definition, indexes, codec, "journal").await?;
```

The bundle must provide persistent checkpoints and a complete atomic transaction.
The channel uses the outbox and checkpoint interfaces; it does not
introduce a mandatory database dependency into drasi-lib. Registered factories
can supply executable record validators through `record_schemas()`. Standard
graph and query schemas are included by `FactoryRegistry::envelope_codec`.

`publish(&envelope)` returns only after acceptance. Its `EnqueueReceipt::position`
is a journal position, separate from the event's producer sequence. Source
positions remain opaque bytes. The producer must serialize its stream and keep
an immutable event while retrying. An identical event still in retained history
returns its prior receipt; changed or expired/regressed retry data is rejected.
`progress()` exposes accepted and per-subscriber processed positions, plus the
last accepted producer sequence and source position.

Interrupted or uncertain storage operations fence the channel. Await shutdown,
reopen the same store and resolve/retry against committed state; an uncertain
write is never reported as definite nonacceptance. The configured backend
determines the crash boundary.

`QosChannel::erase` permanently deletes a non-shared journal: retained records,
subscriber cursors, producer sessions, receipts and component state, in one
transaction; the channel then closes like shutdown, and reopening its storage
opens an empty journal. When the graph erases a source (every managed
deletion, for example `remove_source_by_id(id)`, disposes with
`StateIntent::Erase`) whose admission journal is a graph-owned resource, it
erases that journal once the source's own disposal succeeds; a failed erase
retries the disposal. Borrowed journals keep the journal.

Awaited channel shutdown releases its storage even when a caller retains a
closed channel or endpoint handle. Those old handles remain fenced and cannot
read, publish or acknowledge work in a replacement journal. Managed same-path
replacement preserves the committed journal and subscriber cursors; it does not
copy the data into a new empty channel.

## Opt-in receipts for replayed component output

A component can save its output, deliver it, and crash before saving the fact
that delivery succeeded. Its recovered output has the same logical identity but
can have a new transport ID. Ordinary transport-based retry checks do not cover
that case.

Enable logical output receipts on the persistent channel before its
first event **or pipe binding**, and repeat the call on reconstruction to check
the saved settings:

```rust,ignore
channel.enable_replay(ReplayOptions {
    receipt_capacity: NonZeroUsize::new(128).unwrap(),
}).await?;
```

Normal `publish` and graph-connected sends then recognize retained retries by
the immediate producer's persistent identity and logical sequence. They return
the original journal position without another append or subscriber delivery.
New logical and transport sequences must increase, but need not be consecutive. The original
envelope is preserved; only retry comparison ignores its transport ID/sequence
and the immediate query's post-commit completion timings. Payload, source
position, timestamp, lineage, inherited timings and other context still count.
Query output must carry its own persistent recovery identity and explicit
sequence; inherited markers, snapshots and recovery-skip controls cannot stand
in for live query output.

The receipt and subscriber obligations commit with the event in the same
channel transaction. There is no second journal or recovery worker.
Output replay requires a durable channel with `Backpressure` retention
("output replay tracking requires a lossless persistent QoS channel").
The window holds 1-1,024 receipts independently of handled payload retention.
Changed content, expired receipts and a different producer/query generation
reject explicitly. Identifiers are limited to 256 bytes and serialized receipt
metadata to 4 MiB. The actual storage must guarantee the selected failure scope.
Options and channel settings cannot silently change on reopen.
Replay journals also retain a UUID identifying the actual stored journal, not
its graph resource name. Only the current receipt format (version 2, with that
UUID) opens: an earlier or unidentified record is refused ("output replay
receipt history is inconsistent") and is not rewritten.
Pipe binding cannot race an unfinished configuration commit.

This mode and client admission are mutually exclusive: client admission
assigns source identities, while output replay preserves a component's existing
identity. Both are off unless selected; ordinary channels do not calculate
these fingerprints or maintain these receipts.

**Limits:** receipts do not make separate stores commit as one transaction.
A producer must retain unconfirmed output and retry it unchanged. Size the
receipt window for its unconfirmed output batch; an expired retry fails rather
than silently appending again, and nothing recovers automatically after a
receipt expires. These are acceptance receipts, not a promise of once-only
external effects.

### Remembering where pending output must go

The graph connects those receipts to saved destination lists for its built-in
durable middleware, linear transactions and tracked persistent queries. Before
processing, the producer saves every outgoing replay-enabled QoS destination:
output port, receiving component and input port, journal UUID and subscriber.
It uses its own state/progress/output transaction, not another owner.

That list cannot change while any output remains unconfirmed. The graph checks
changes before mutation and again after pausing processing, because output could
commit while the pause is being requested. Reopening under a different journal,
removing a destination or disabling tracking cannot silently drop pending work.
After all pending output is accepted, the list may change.

**Replacement policy:** pending output follows the replacement's new configuration
when its component ID, ports, journal and subscriber stay the same. For example,
a changed destination URL takes effect for pending output. The saved list does
not pin the destination's old configuration or generation.

After a pause or restart, retained output is queued again without rerunning the
committed computation. All required branches may be retried: their receipts
prevent duplicate appends within the configured window. The producer confirms
the whole batch only after forwarding finishes; there is no separate per-branch
completion journal.

Membership is bounded to 256 destinations, with 256-byte identifiers and a 1 MiB
record limit. A cached SHA-256 fingerprint is saved alongside the producer's
progress in the same transaction. Missing or mismatched records fail recovery;
the hash is calculated at binding/reconstruction, not per envelope, and adds no
envelope annotations. Ordinary memory paths have no membership journal or hash.
Queries validate saved membership before automatic reset and reject reset while
destinations remain bound. Complete pending output and explicitly unbind first;
damaged storage requires repair, not automatic clearing.

This support is built into the participating Rust producers, and into plugin
continuous models whose factories declare `Capabilities::durable_output` (with
indexed processing, committed input progress and a startup continuation): the
Host's processing service keeps their destinations and calls
`PluginDurableOutput`. The default continuous model hook rejects nonempty
bindings ("this continuous model does not support durable output destination
tracking"). Untracked branches are not upgraded, and no pipe provides the
broad `Transactions` or `ExactlyOnce` pipe capabilities.

## Opt-in producer admission (Rust service)

### Coordinated feedback shutdown

For a graph whose awaited processing callbacks submit feedback to admitted
Sources, enable `DrasiLib::builder().with_feedback_shutdown(true)` (or
`Graph::builder(...).feedback_shutdown(true)` for a standalone graph).
The serialized instance setting is `feedbackShutdown` (a definition's
`instance.feedbackShutdown`), defaulting to `false`.
This opts into a **bounded finite feedback drain** on whole-graph stop, including
`DrasiLib::stop()` and `shutdown()`. It is not a promise to finish future scheduled
work or an arbitrary nonterminating feedback loop.

External callers keep their `Arc<SourceAdmission>`. A reaction, continuous model or
scheduled processing callback uses the distinct `FeedbackAdmission` view:

```rust,ignore
// Store this view in the component, or obtain it inside handle/transform.
let feedback = source_admission.feedback();

// Run inside the opted-in graph's awaited processing callback.
feedback.wait_active().await?;
let session = feedback.register_producer(producer_id.clone()).await?;
let receipt = feedback.admit_wait(&session, sequence, &unchanged_input).await?;
```

`FeedbackAdmission` also exposes `producer_status` and `admission_receipt`.
Keep producer identity, sequence and payload stable on retries, just as with
ordinary admission. The capability checks the executing graph's context:
external callers, another graph, lifecycle hooks and independently spawned
workers cannot use it. It does not confer cancellation safety on external effects.
All admitted publication must still go through the graph service, not direct
`QosChannel` writes.

Code shared by callbacks and external ingress can choose its path with
`source_admission.in_feedback_context()`. It is true only inside an awaited
processing callback of that admission's opted-in graph, and false for ordinary
graphs, external callers, spawned workers and other graphs. It grants no
authority: the chosen capability still enforces the executing context.

Whole-graph stop fences **new external submissions** first. An external
`wait_active` then returns `Closed`, even while `is_active()` still reports the
mailbox retained for internal feedback. Requests already submitted to the bounded
mailbox remain owned until execution or an explicit failure. External callers
waiting for mailbox space or retrying a rejected full journal are not accepted
work and are woken with `Closed`.

The controller keeps subscribers and admitted Sources running while queued data,
in-flight callbacks, admitted wakeups, their output continuations and their
acknowledgements drain. It quiesces ordinary non-admitted producers/services using
their lifecycle contracts. Wakeups not yet admitted at the fence are
not polled again: their pending state belongs to the component/provider and must
survive cancellation/restart under its declared recovery contract. A partial
host-collected reaction batch remains owned through handling and acknowledgement.
This option does not discover arbitrary worker, network or resource dependencies.

The final boundary is not a one-time empty-queue sample. Graph work is registered
before a receive or wakeup is polled, retained through processing/acknowledgement,
and sequenced with mailbox submissions. The controller seals further processing
only when no work is active and every pipe reports idle at an unchanged activity
epoch. If sealing wins a dequeue race, the receiver is not polled; accepted input
remains with its pipe/provider. Subscribers are not individually parked
while other callbacks still need them to relieve backpressure.

Failure remains failure. Unknown pipe-idle evidence, processing failures and
nonterminating or self-capacity-blocked feedback do not become successful stops.
The cleanup budget bounds the drain; the ordinary cancellation/cleanup path
preserves actual durable journals and unacknowledged cursors. An installed drain
whose subscriber fails returns that processing cause rather than waiting for an
impossible acknowledgement until timeout. A failed shutdown is not proof of clean
handling; preserve its error and resolve uncertain effects/receipts before retry.
Stopping alone never retires subscribers or authorizes deletion of accepted data.
Volatile data and arbitrary external side effects are not made durable by opting in.

A capacity-one source whose handler must synchronously admit another record
before acknowledging the first has a causal capacity cycle. This contract returns
a bounded failure and retains the first record; it neither increases capacity nor
pretends feedback was accepted. A full journal with an independently progressing
subscriber can drain normally.

With the option disabled, a stop shuts sources down first and admission stays
fail-fast. A scoped stop/quiesce keeps its selected-edge semantics;
it is not a feedback-aware partial-graph barrier. A successful whole-graph stop
followed by start reopens external admission on the new activation without
resetting durable producer sessions or receipts.

### Durable admission setup

`QosChannel` can also own durable client acceptance. Rust sources delegate
publication to the graph using `SourceAdmission`. HTTP/gRPC sources can
bind the same service through the optional service-v1 interface and their
[separate durable protocols](../../components/network-common/NETWORK.md#optional-durable-admission).
Enabling the channel alone does not upgrade an arbitrary connector's responses.

Configure it before the channel's first event:

```rust,ignore
channel.enable_admission(AdmissionOptions {
    construction_scope: "my-instance".into(),
    graph_id: "my-graph".into(),
    component_id: source_id.clone(), // the source's ComponentId
    max_producers: NonZeroUsize::new(64).unwrap(),
    receipts_per_producer: NonZeroUsize::new(128).unwrap(),
}).await?;
let session = channel.register_producer(client_id).await?; // a ComponentId per client
let receipt = channel.admit(&session, 1, &input).await?;
```

The channel must be persistent and backed by a provider explicitly
guaranteeing that committed data survives a process restart (`persistence`). Acceptance uses the
channel's atomic transaction and journal, not a second WAL. Admission never drops an
accepted write: the channel's retention must be `Backpressure`
(`enable_admission` refuses `PruneOldest`), so a full journal refuses the
submission and the caller decides what to do: `admit` returns at once, and
`SourceAdmission::admit_wait` (below) waits for room until the caller cancels
it. The network sources' session
protocols answer HTTP 429 with `Retry-After` or gRPC `RESOURCE_EXHAUSTED`, and
their server-sequenced requests 503 with `Retry-After` or gRPC `UNAVAILABLE`.
Admission refuses input while the channel has no active subscriber ("admission
requires at least one active subscriber obligation"). Retiring a producer
waits until every subscriber has read its accepted input. The receipt confirms
durable acceptance for that scope, **not** downstream processing or an external
effect.

Registering an active name returns the same saved session. Each client submits
consecutive sequence numbers starting at one. Retrying a retained number with
the identical encoded input returns the original receipt without writing again.
A changed payload, including changed input identity/metadata/context, is a
conflict; adapters must normalize client input deterministically. The journal
assigns its own stable identity and global position, while preserving the
input's timestamp and upstream metadata in lineage.

`admission_receipt` resolves a lost response. It returns `None` only for the
session's next unaccepted sequence; a future gap, expired receipt or invalid
session is an explicit error. `producer_status` exposes the next sequence and
earliest retained receipt. After an uncertain write or cancellation during
storage work, await shutdown and reconstruct before trusting a lookup. This
also applies to lost registration or retirement responses.

Limits are at most 1,024 active producers, 1,024 receipts per producer and
16,384 receipts in total. Admission names/scopes are at most 256 bytes, and
serialized channel metadata is capped at 4 MiB. Journal capacity and codec
message limits separately bound retained input. Receipts can outlive handled
payload eviction, but numbers outside the configured receipt window remain
expired forever within that session. There is no time-based expiry or background
pruning worker.

### Graph-owned source binding

Construct `SourceAdmission::new(channel.clone(), output_port).await` after
enabling admission, and return the same handle from `Source::admission`.
The graph drives this source's admission requests instead of calling `next`.
The component must not maintain a second queue or emit accepted inputs again.

Every outgoing edge must use that actual QoS channel, with strict replay and
the same output port/stream. Mixed memory/QoS edges, a different channel with
identical settings, untracked subscriptions and missing outputs are rejected.
Component and graph identities must match the persisted admission identity.
Activation also checks the construction scope: standalone graphs use their
graph ID; instance factories receive the owning DrasiLib's scope. Incomplete
graph assembly can defer connecting outputs, but cannot activate without them.
Live reconciliation cannot replace these edges with weaker transports.

The graph derives acceptance/replay evidence from the bound service, rather than
requiring a plugin to make its own durability claim. It validates the final
output schema, stream and sequence **before** the journal commit. Validation,
capacity and busy failures do not consume a client or graph sequence. Accepted
entries already belong to every QoS subscriber, so there is no second send.

The handle exposes `register_producer`, `retire_producer`, `producer_status`,
`admission_receipt`, `admit` and `admit_wait`. All use one mailbox with 16 waiting
requests and at most one executing request, driven by the graph's task.
`admit` remains fail-fast: full mailboxes return `Busy`; admission can also return
`Busy` while a subscriber commits its progress. Clients retry with the same
session, sequence and unchanged input.
Only one graph admission owner can bind a channel, even through different handles.
No admission worker is spawned.

`admit_wait(&session, sequence, &input).await` waits for mailbox space, journal
mutex contention and subscriber capacity using notifications, not polling,
timers, another queue or another worker. A full-journal response releases the
graph task before the caller waits, so producer metadata requests can still run.
It preserves the same session, sequence, payload comparison and receipt rules.
Even a full journal returns a retained exact duplicate receipt or payload
conflict immediately once the request is processed. Registration and other
metadata operations stay fail-fast.

The caller supplies any deadline, for example
`tokio::time::timeout(deadline, admission.admit_wait(&session, sequence, &input)).await??`.
Cancellation while waiting for mailbox space, queued execution, journal mutex or
subscriber capacity does not consume input or sequence. Once storage work starts,
a lost response has the same uncertainty rules as `admit`: do not automatically
resubmit uncertain writes. Stop, channel closure and failures wake pending waits;
a wait cannot cross into a restarted activation. Invalid sessions/sequences,
conflicting or expired retries, storage failures and uncertain writes are
returned, not retried as capacity pressure.

After successful host/graph startup, await
`SourceAdmission::wait_active(&self) -> Result<(), PipeError>` before the first
producer registration or submission. `DrasiLib::start`, a startup report and
`ComponentHandle::wait_started` cover component startup, not the first poll of
the separate processing task that binds the admission mailbox.

`wait_active` observes the actual mailbox using retained activation state and
notifications, not polling. An already active mailbox satisfies late waiters.
Each processing activation has its own generation: a pending wait cannot succeed
on a later restart after the original activation was revoked. Stop/cancellation,
channel closure and an obsolete activation return `Closed`; reported worker or
graph failures remain errors, with typed graph causes retained under `Backend`.
Calling before processing has been scheduled returns `Closed`, not a wait for an
unspecified future startup. A stopped/replaced handle cannot provide readiness
for another mailbox.

The caller owns the timeout/cancellation policy, for example
`tokio::time::timeout(deadline, admission.wait_active()).await??`. Dropping the
wait does not cancel activation or alter admission state. Success is only a
mailbox-availability observation: it does not reserve capacity, prevent a
concurrent stop, drain replay, advance a checkpoint, or establish downstream
completion. Handle subsequent operation failures normally; do not retry arbitrary
`Closed` errors or treat uncertain acceptance as rejection.

Before activation and after stop, requests return `Closed`. Cancelling a request
before the graph takes it prevents that request from executing. Stop/cancellation
closes queued requests. An interrupted executing write returns an uncertain
outcome: `AcceptanceUnknown` for input, `AcknowledgementUnknown` for producer
metadata. Await channel cleanup and reconstruct before resolving its receipt or
session. A normal idle stop permits rebinding; it does not reset saved sessions,
accepted input or subscriber obligations. A cancelled transaction does **not**
become safe merely by restarting the source.

New input returns `CapacityExhausted` while a full journal has required unhandled
work. Concurrent admission returns typed `AdmissionRejection::Busy`, not another
internal queue; callers must bound their own requests and retries. Invalid
session/sequence, conflict and expiry are also typed `AdmissionRejection` causes
inside `PipeError::Backend`.

`retire_producer` succeeds only after every active subscriber has passed that
producer's last input. Reusing the name then gets a new persisted epoch. A token
from the retired session or another journal cannot authorize new input.
Changing admission settings or the channel definition on reopen is rejected
until explicit transition policies exist. Raw `publish` cannot bypass sessions
to append new input on an admission-enabled channel.

A source keeps its own durable key-value state in the same journal storage
(`SourceAdmission::component_state`, the plugin `component_state` service), and
`SourceAdmission::admit_with_state` commits state mutations in the same
transaction as the admitted input. A retained retry returns the original
receipt without applying the state again.

Fast channels do not enable this service: they create no producer ledger, hash
no payloads and gain no admission worker. A channel without admission stores
no admission state in its metadata.

## Completion and membership

Receiving or dropping a delivery is not completion. The subscriber/graph explicitly
completes it with `HandlingOutcome::Handled` after the negotiated boundary.
Failed or abandoned acknowledgements leave the record replayable. A single
subscriber has one outstanding delivery, so acknowledging a later item cannot
skip an unfinished earlier item.

For stateful processing, a transaction must commit its input checkpoint, state
and recoverable output before upstream retirement. A pipe acknowledgement is a
separate short transaction, not a database transaction held open during business
code. Replayed input is deduplicated by the processing transaction.

An acceptance-only reaction queue cannot masquerade as a handled reaction.
Arbitrary external effects remain at-least-once unless the destination supplies
idempotency or an appropriate transaction: a query replays unconfirmed output
under the same query sequence, so a reaction that records effects deduplicates
by that sequence. A reaction that keeps a view declares a snapshot input and
replaces its view at every start instead.

For retained pipes, a generation revoked before commit rolls back staged data
and permits rebinding after confirmed rollback. Cancellation, rollback failure
or an ambiguous commit still fences the owner until cleanup/reconstruction.

On persistent reopen, compatible channel-definition changes (stream, capacity,
durability and retention) preserve every subscriber's position. Channels with
admission or output replay receipts refuse any setting change. Subscribers are
never part of that comparison.

`retire(subscriber)` explicitly abandons a disconnected subscriber's outstanding
obligation; the graph calls it when it removes the edge (unsubscribing), unless
it removes the subscriber's component without erasure. Each edge's pipe names
its subscriber; a graph definition defaults it to the subscriber's component
ID, and a pipe's `subscriber` sets another. Subscribing a
retired name again is a fresh start: the new cursor comes from the new edge's
`SubscriptionStart`, never from the retired position. Capacity reductions that would discard required history fail
under `Backpressure`.

`PruneOldest` permits loss. A lagging endpoint defaults to
`ReplayGapPolicy::Strict`; `SkipWithNotification` must be explicitly selected
and logs the skipped half-open interval after the cursor advancement succeeds.
Cancelled or failed advancement does not log a successful skip. This diagnostic
is not a durable audit-delivery guarantee. Strict gap detection is not a
substitute for lossless retention.

A restarted subscriber that bootstraps, such as a persistent query, checks its
strict inputs before it resumes (`StartContext::retained_inputs`). When input
it has not read was pruned, the start applies its recovery policy instead of
failing later on the gap: `Strict` refuses to start (`SourceResetRequired`);
`AutoReset` resets, reads a fresh snapshot from its bootstrap provider and
moves the input to the journal's head, which becomes that snapshot's cut.

## Declarative hosts

`DesiredPipe::Qos` stores the resource, subscriber, channel definition, start,
gap policy and optional `shared_storage`. The resource and pipe definitions must
agree. The start is part of the edge's description, so changing one edge's
start rebinds only that edge.

A graph definition writes a connection's `pipe: {kind: qos, stateStore, capacity, …}`
(see [Pipes](graph-definition.md#pipes)). DrasiLib compiles every `qos` pipe that
reads one producer port through one store into one channel, the resource
`qos/<producer ID>/<port>/<store>`, and gives each input its own subscriber.

`HostManagementResources` resolves the `qos` resource entry
(`drasi_contracts::resources::ResourceEntry::Qos`):

```json
{
  "kind": "qos",
  "channel": {
    "stream": "producer/out",
    "capacity": 128,
    "durable": true,
    "retention": "backpressure",
    "maxEntryBytes": 67108864
  },
  "provider": "processing-storage"
}
```

Register `processing-storage` with `HostManagementResources::with_state_store`.
Without `provider`, a durable channel is stored in the entry's single resource
dependency, a store of purpose `StateStore`; a volatile channel needs neither.
`maxEntryBytes` bounds one journal entry and defaults to 64 MiB.
`QosChannelDefinition::settings` converts a channel definition into the entry's
`channel`.

A source with durable admission is a graph-owned `qos` journal entry with an
`admission` recovery for that source, owned by the source; the source's
`admission` dependency is bound to it and every outgoing edge is a strict QoS
pipe whose subscriber defaults to the subscriber's component ID, starting from
the earliest retained input. Adding or removing a subscriber changes only its
own edge. Host-created channels require graph cleanup ownership ("host-created
QoS resources require graph ownership"). Drasi Server builds its instances with
the Host SDK from graph definitions, so it resolves these entries the same way.

Configuration-store persistence remains separate from processing storage.
Neither persistent configuration nor a durable pipe upgrades a connector that
acknowledges upstream before reaching the durable pipe. Use durable source
admission or an ingestion API that returns the pipe's actual durable
acceptance.

## Query and timer handoff

The explicitly registered query factory constructs a graph-owned query
component. The query plugin runs the Core evaluator and the shared query
implementation; actual storage resources retain transaction ownership. Persistent output records are
retained until forwarding is confirmed, then remain available within the query's
ordinary replay window.
The query retains its result snapshot and logical result sequence; a replay gets
a fresh transport sequence without applying query state changes again.

Source input also has two positions: the original source position used to
suppress repeated computation, and the consumed transport sequence used by the
pipe. The transaction stores these separately. Replayed logical input can
advance transport progress without evaluating the query or transactional steps
again.

`QueryScheduledSource` is independently reusable through
`QuerySchedulingResource`. The transaction-bound query exposes only committed
schedule observations to it. A due notification never removes work; the query
transaction atomically pops the due item, reevaluates it
and records its output. Schedule insertion, replacement and cancellation use
the same transaction as the query state that caused them.

The non-query `scheduled_processing` service (`Capabilities::scheduled_processing`)
uses the same committed wakeup policy and actual processing transaction for
requests and completion, and requires persistent atomic checkpoints. Neither
scheduled completion nor retained output is proof of exactly-once external
effects.

The query processing identity includes the current execution-format version.
Processing data of another execution format is not migrated. Use a fresh
processing namespace or an explicitly supported reset/rebootstrap; do not assume
such data can be resumed under another evaluation/ordering contract.
