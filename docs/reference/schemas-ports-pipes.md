# Understanding schemas, ports, and pipes

[Maintainer's guide](../../lib/docs/computation-graph-maintainers-guide.md) |
[Settings reference](settings.md) |
[QoS and durable handoffs](pipe-qos.md) |
[Transactions](transaction-model.md)

This describes the current implementation.

Read sections 1-2 for the overview, 3-4 for data and connection rules,
[5 for pipe choices](#5-the-five-pipe-families), and 6-8 for execution and limits.

## 1. The big picture

The three mechanisms answer different questions:

| Mechanism | Question it answers | What it does not do |
|---|---|---|
| **Schema** | What does this data mean, how is it represented, and is it valid? | Decide when or how reliably it is delivered. |
| **Port** | Where can this component send or receive data, and what does that connection require? | Store messages or perform the component's work. |
| **Pipe** | How does data travel between these ports: in what order, with what buffering and recovery? | Interpret business data or make the subscriber's external actions transactional. |

The Computation Graph joins these pieces and runs the components.

```mermaid
flowchart LR
    A["Source<br/>Output: graph changes"] --> P1["Pipe"]
    P1 --> Q["Continuous model, such as a query<br/>Input: graph changes<br/>Output: graph changes (result rows)"]
    Q --> P2["Pipe"]
    P2 --> B["Subscriber<br/>Input: graph changes"]
```

**The component changes the data; the pipe transports it.** Each connection must
have matching schemas at its two ends. A continuous model can accept one schema and
produce another, but a pipe cannot perform that conversion for it.

A pipe carries a **change envelope**, not necessarily one record. An envelope
can contain several additions, updates, and deletions. Consequently, a capacity
of 100 means 100 envelopes, not 100 records or a fixed number of bytes.

## 2. What is built in, and what belongs to components?

| Responsibility | Who provides it? |
|---|---|
| Schema, record, envelope, port, and pipe interfaces | The Computation Graph library. |
| The standard graph-change schema, which query results also use | The library, with validators and conversion helpers. |
| A custom schema and its validation rules | The component author or a shared schema library. Multiple components can use the same schema. |
| A component's port names, directions, schemas, and required delivery guarantees | The component's fixed description, checked by the graph. |
| Which components connect, and which pipe/configuration each connection uses | The application or pipeline builder; the graph validates and establishes the connections. |
| Queuing, retained history, acknowledgements, and pipe closure | The chosen pipe implementation. The library supplies five families described below. |
| Durable storage | An explicitly supplied storage provider. Selecting a pipe does not silently install a database. |
| Business processing, saved component state, and external effects | The component, using any explicitly supported transaction/recovery facilities. |

These mechanisms are reusable, not hard-coded for each component. Custom pipes
implement `PipeProvider`; custom components use the same port/envelope contracts.
`DesiredPipe::External` describes a caller-supplied pipe, not a sixth built-in
delivery guarantee. Reconstructing it requires that external binding again.
The graph normally receives outputs from components and supplies their inputs;
components do not need to operate pipe senders/receivers themselves.
The `DrasiLib` query and component APIs use pipeline builders over this
runtime. Each DrasiLib has one root graph; configured query components and their
input/output helpers are members of that graph using these same mechanisms.

Pipes are in-process connections. Network protocols and network ingestion belong
to source/reaction components; a durable pipe alone is not a durable network receiver.

## 3. Schemas: from a description to checked data

### The description and the checking code are separate

A `SchemaDescriptor` contains:

- An ID and a nonzero version.
- An encoding name: how to interpret the record's bytes.
- Nonempty definition bytes, written in a consistent form by the schema provider.
- A calculated fingerprint, which is a compact identifier, **not sufficient proof
  that two schemas match**.

Connections compare the **entire descriptor**, not just its name, version, or
fingerprint. Two definitions that mean the same thing to a person but have
different bytes do not match automatically.

A `Schema` combines that description with executable checking code,
`RecordValidator`. The validator checks record keys, encoding, image structure,
business constraints, and embedded identity where applicable. The graph does not
interpret arbitrary definition bytes as JSON Schema or infer a validator from them.

For example, a temperature schema could require a nonempty sensor ID and a numeric
reading with a stated unit. That rule belongs in its validator. The standard
graph-change schema understands Drasi graph changes; it does not automatically
enforce your application's required properties on every node.

**Trust boundary:** the library requires a validator and calls it, but cannot
prove its business rules are correct. Two providers claiming the same descriptor
must implement the same validation meaning.

### Records and changes

A record has a validated key, bytes that cannot be modified, and an image kind
(what those bytes represent):

| Image kind | Meaning |
|---|---|
| `Full` | A complete record. |
| `Patch` | Only the changes to apply; omitted fields are unchanged under that schema's rules. |
| `Partial` | Some known previous values, not a complete record or an instruction to update it. |

A `ChangeSet` is an ordered list of operations using **one schema**:

| Operation | Required content |
|---|---|
| Add | A full after-image. |
| Update by replacement | A full after-image; optional full or partial before-image. |
| Update by patch | A patch after-image; optional full or partial before-image. |
| Delete | A validated key; optional full or partial before-image. |

Construction rejects mismatched schemas or record identities and duplicate or
out-of-order operation numbers. It does not sort or repair invalid input. Operation
numbers need not be consecutive. An empty change set is allowed; it can accompany
an explicitly identified control event such as scheduled query work.

Validation happens when records/references and change sets are constructed.
Record fields are private and immutable afterward, so normal in-process routing
need not repeatedly decode every record. The graph still checks the envelope's
schema against the port at emission and delivery.

### The envelope around the data

`ChangeEnvelope` adds an event ID, producer stream, increasing sequence number,
optional timestamp, and optional source position. It also carries ancestry and
append-only annotations.

These identities have different purposes:

| Identity or position | Purpose |
|---|---|
| Record key | Which business record changed. |
| Change-set ID + operation number | Which particular change within a batch. |
| Envelope ID | Which logical event; the producer is responsible for uniqueness. |
| Stream + sequence | Ordering new emissions from one producer output. Gaps are allowed. |
| Retained journal position | Where a pipe stored an event and how far a subscriber has handled it. |
| Source position | A connector or write-ahead-log position that the pipe preserves without interpreting; its presence alone proves no durability. |

Cloning an envelope shares the immutable event and existing annotations. Adding
an annotation to one branch does not change another branch. A continuous model creates
a new event, usually with `derive`, rather than modifying its input. Recorded
ancestry follows a single input chain; it is not a complete history of every
input contributing to a multi-input computation.

### Storage and plugin boundaries

The standard data schema is `drasi.graph-change`. A query's result row is an
ordinary graph node on it (`QueryChangeCodec::schema` returns the same schema);
there is no separate query-row schema. Its record encoding
(`drasi-element-msgpack-v2`) is separate from the envelope's storage/wire
format.
A codec is the code that turns data into stored/transmitted bytes and back.

`EnvelopeCodec` explicitly writes a versioned JSON storage envelope. Decoding
requires registered executable schemas and rebuilds checked records/change sets.
Unknown or conflicting schemas fail. Its maximum encoded size is configurable.
Factories can supply custom schemas through `record_schemas()`; the factory
registry's codec includes the standard schema.
This is explicit registration, not automatic discovery through a global schema
service.

Plugins use a separate binary envelope codec and versioned plugin contract.
There is no universal automatic conversion between schema versions, and saving a
descriptor does not save its executable validator.

## 4. Ports and the checks required to connect them

A `PortDescriptor` has a name, an input/output direction, one schema descriptor,
and required pipe capabilities (delivery guarantees). It is a description, not a
queue, running task, or storage owner. Port names must be unique **within the component**,
including across its input and output ports.

Sources have data outputs only; reactions have data inputs only; continuous
models, Continuous Queries included, have both; bootstrap providers have only
bootstrap outputs; services have no ports ("invalid role/ports/completion for
…"). Port descriptions must remain fixed for a
running component instance. A change of interface requires an appropriate
replacement, not silently changing the description while processing.

Before establishing a connection, the graph checks:

1. Both component/port names exist, the connection runs from output to input,
   and both ports are of one kind (data or bootstrap).
2. Their full schema descriptors match.
3. The pipe satisfies both ports' requirements and any graph-wide requirements.
4. The pipe has a finite nonzero capacity, compatible resources, and an ordering
   capability the graph supports.
5. A reaction claiming only acceptance is not connected as though it confirms handling.
6. Stream ownership and graph structure are valid: no duplicate connection, data
   cycle, or conflicting producer-stream binding.

When a provider creates the actual pipe, the graph checks that its capabilities
match its earlier declaration. The provider supplies a sender, a single receiver,
and a separate `PipeControl` for closing, cancelling, and checking for pending
work. Retained and shared pipes also need their explicitly bound resources.
Declarations are checked promises; they do not
prove the implementation keeps those promises under every failure.

Unused inputs and outputs do not block startup or configuration loading. A
configured relationship to a missing peer is different: it remains visible and
waits for binding. Connect a producer's stream before wiring its live output.
One data connection also carries a subscriber's addressed initial-state lane;
only a local bootstrap provider is attached separately. When two data ports
have the same direction and schema, declare which one a state port serves with
`PortDescriptor::for_data_port`. The graph never substitutes the other port's
state. For a continuous model's bootstrap input, the SDK supplies this
association from the input named in its capabilities.

**One port does not necessarily mean one connection.** An output can feed several
components, and an input can receive several producers. However, one producer
output cannot feed multiple input ports on the *same* component: separate queues
for that stream could undermine its ordering.

### Choosing a port format

A factory's default ports use the standard `drasi.graph-change` schema unless
it documents otherwise. A factory that genuinely implements more than one schema
on a port can let configuration select among them with the reserved literal
`ports` field:

```json
{ "ports": { "out": { "format": "vendor.columnar-batch-v1" } } }
```

The format name is `<schema id>-v<version>`. Resolution is pure and happens
before construction or any I/O:

- Only formats the factory declared for that port are accepted, including its
  default. An unknown port or format, or a malformed `ports` value, is an error.
  Nothing falls back to the default, and no codec or converter is created.
- Unmentioned ports keep their defaults, direction and pipe requirements, so
  multi-port components keep every other port.
- The specification's declared ports must be exactly those the configuration
  resolves to; the graph rejects a mismatch while validating the definition,
  before any factory `create`.
- The edge check is unchanged: complete descriptors must match, so connecting a
  custom format to a default-format port still needs an intentional conversion.
- Changing the format of a persisted port is a stopped reconfiguration; existing
  journals are not reinterpreted.

A factory with alternatives builds a `PortFormatCatalogue` (default ports plus
`PortFormatAlternative`s), returns it from `ComponentFactory::port_formats()`,
declares the field with `ConfigurationSchema::with_port_formats()`, and uses
`PortFormatCatalogue::describe` in `specification_from_config`. The built-in
standard factories do not declare alternatives: they expose graph-change only
and reject a `ports` field as an unknown configuration field. Plugins list
alternatives in `Capabilities::port_formats`; see the Host and plugin SDK
READMEs.

### Primary ports for shorthand endpoints

A shorthand that names a component without a port resolves from actual
declarations only (`PortPrimaries::resolve`): an explicit port, which must exist
with the requested direction; otherwise the factory's designated primary port for
that direction; otherwise the single port of that direction. Zero ports, or
several without a primary, are errors that list the candidates. A port is never
chosen by position or by the names `in`/`out`. A factory designates at most one
primary input and one primary output by port id (`ComponentFactory::primary_ports`,
plugin `Capabilities::primary_ports`). Each must name an existing port of that
direction; the graph and the manifest check this before construction. A
primary survives format selection because only the format changes, not the id.

### What the capability names promise

| Capability | Meaning in the current implementation |
|---|---|
| `FifoPerStream` | Preserve each producer stream's send order; the producer/graph must submit it in sequence order. Not a global ordering of all producers. |
| `RankedEventOrder` | Select among the next available events from producers using event time and rank; a distinct alternative to the ordinary FIFO declaration. |
| `Backpressure` | Capacity pressure waits or fails explicitly rather than silently discarding. It is not a messages-per-second limit. |
| `RetainedHistory` | Keep a bounded history within the store's lifetime, which may be memory only. |
| `DurableAcceptance` | A successful send survives the storage provider's documented failure boundary. |
| `Replay` | Replay retained durable data. This capability requires `DurableAcceptance`; memory history can redeliver without advertising `Replay`. |
| `ExplicitAcknowledgement` | Delivery includes a separate, one-use means of confirming handling. |
| `Transactions`, `ExactlyOnce` | Names exist in the contract, but the graph refuses a pipe advertising them (`ContractError::UnsupportedCapability`). No built-in pipe supplies these general transport guarantees. |

An input requiring durable acceptance cannot connect through a volatile bounded
pipe. The graph rejects the connection; it does not upgrade the pipe or relax
the requirement.

## 5. The five pipe families

**Volatile** below means lost when its in-memory owner/process is lost.
**Acknowledgement** means local handling confirmation, not proof of all downstream
or external effects. A **journal** is an ordered stored history; **QoS** stands
for quality of service.

| Family | Buffer arrangement | What happens when full? | Handling acknowledgement | Survives process restart? |
|---|---|---|---|---|
| Bounded | One queue per connection; count-only or opt-in byte-bounded | Producer waits | No | No |
| Broadcast | One queue per connection | Discard oldest queued envelope | No | No |
| Ranked input | One shared queue across producer connections | Wait, or discard incoming envelope, by configuration | No | No |
| Retained | One journal and one subscriber read position | Wait for handling, or prune oldest history | Yes | Only with persistent store |
| QoS channel | One shared journal; separate progress for each subscriber | Wait for slowest required subscriber, or prune oldest history | Yes, per subscriber | Only in persistent mode |

### Bounded: the simplest waiting queue

`BoundedPipeConfig { capacity }` supplies FIFO (first-in, first-out) delivery and
backpressure using a bounded Tokio channel. It has no history, replay, or
acknowledgement.

Capacity becomes available when an envelope is **received**, not when processing
finishes. A successful send only confirms enqueueing. Use it when temporary
in-process buffering is enough and losing that queue on a crash is acceptable
or recoverable elsewhere.

`ByteBoundedPipeConfig { capacity, max_bytes }` adds an **opt-in serialized-byte
budget** to the same FIFO and lifecycle contract; `BoundedPipeConfig` and its
stored shape are separate. The stored pipe configuration is:

```json
{"ByteBounded": {"capacity": 128, "max_bytes": 1048576}}
```

The charge is the exact complete `BinaryEnvelopeCodec` representation, including
record payloads, identifiers, schema, system metadata, annotations and lineage.
Sizing does not allocate an encoded payload copy, although frame construction
uses temporary metadata/operation collections. It needs no decoding registry.

Both count and byte capacity must be available before acceptance. An envelope
larger than the entire budget is allowed **only as an exclusive singleton**:
it reserves the full budget until received or discarded. A pending send cannot
hold up graceful draining, and cancelling a wait releases its reservations.
Received deliveries release capacity even if downstream handling has not finished.

`capacity` must be positive and fit Tokio's channel limit. `max_bytes` must be in
`1..=min(tokio::sync::Semaphore::MAX_PERMITS, u32::MAX)` (at most 4,294,967,295
bytes on a 64-bit host). Invalid limits fail explicitly ("pipe byte budget must
be in 1..=…"). A graph definition writes it as a `bounded` pipe with
`maxBytes`.

This is **not a heap or process-RAM limit**: allocation overhead, unaccepted sender
arguments, downstream work and component-local state are not charged as queued
data, and the oversized singleton can exceed the nominal budget. Admission
reservations may temporarily consume quota before acceptance. Independent fan-out
pipes each charge full wire size even when their payload allocations are shared.
Retained/non-shared QoS budgets are configured on their journal owners, as
described below. This FIFO option does not change ranked or broadcast admission.

### Broadcast: keep moving and accept loss

`BroadcastPipeConfig` adds a `lag_policy`. When full, it removes the oldest
queued envelope so the new one can be accepted.

`Report` returns a `Lagged` error to the receiver; the graph treats that as a pipe
failure, not a successful delivery. `SkipWithNotification` logs/counts skipped
envelopes and continues. Neither option can recover the removed data.

Despite the name, a `BroadcastPipe` has **one receiver**. Sending to several
components normally means several graph connections and queues. This differs
from the shared QoS journal below. Use it only where missing older events is an
explicitly acceptable tradeoff; it cannot carry an exactly-once input.

### Ranked input: combine several sources predictably

`RankedInputPipeConfig` binds to a shared `RankedInputQueue`. Its settings identify
the queue, shared capacity, source rank, optional source identity, and
`drop_when_full`. Each rank has one live binding.

The queue preserves producer progress while comparing the earliest admitted
event for each producer by timestamp, then rank, then sequence. A later sequence
with an earlier timestamp cannot jump ahead of that producer's earlier work.
It never waits for unseen events from an idle source.

Wrapped source events must contain their authoritative source identity/sequence
and timestamp. Input uses its envelope sequence and must supply event time.
Missing required metadata fails rather than inventing an order.

Configured query pipelines use this shared inbox. Source rank comes from the
query's ordered source list; scheduled notifications have their own rank.
Every pipeline input binds with `drop_when_full: false`, so a full inbox makes
its producers wait.

Lossy ranked input discards the **new incoming** envelope, unlike broadcast's
oldest-envelope eviction. It counts the discard but returns a successful receipt:
acceptance into an explicitly lossy policy does not imply eventual delivery.

### Retained: one subscriber can resume unfinished deliveries

`RetainedPipeConfig` names a store resource, capacity, durability, retention
policy, and gap policy. The supplied store must agree with the declaration.

`MemoryEnvelopeStore` keeps history and progress only while that object lives.
`IndexedEnvelopeStore` uses supplied persistent storage that can commit related
updates together, plus a registered envelope codec. The durable store requires
an owner that can finish pending storage work during awaited cleanup.

There is one subscriber read position and one outstanding delivery. Dropping
its acknowledgement, or reporting failed handling, does not advance progress.
It becomes eligible for redelivery while still retained. A new binding invalidates
old binding handles; independent subscribers must not share this single cursor.

`Backpressure` waits if making space would remove unhandled work.
`PruneOldest` permits that loss. A missing position then fails under `Strict`,
or is explicitly skipped and logged under `SkipWithNotification`.
Acknowledged history can remain until capacity pressure removes it.

By default, persistent retained storage loads its committed window once,
validates its records and progress, and caches serialized bytes. It can instead
use `IndexedJournalOptions::page_limits` to scan and cache bounded pages.
Reducing capacity or a byte quota on reopen preserves the older window until
its obligations can safely be removed.
Failed/cancelled loading cannot install a partial cache; uncertain writes require
cleanup and reconstruction, not reuse of cached state.

This is a lower-level single-subscriber facility, not automatic duplicate
suppression for retried producer sends.

`MemoryEnvelopeStore::new_with_byte_budget`,
`IndexedEnvelopeStore::try_new_with_byte_budget`, and
`IndexedEnvelopeStore::try_new_with_options` configure optional journal-byte
limits without changing `RetainedPipeConfig`. They charge full binary-envelope
size even when persisted records use the JSON envelope codec. A budgeted append
plans all count/byte pruning before mutation; under backpressure, every removed
record must already be handled. An oversized record requires an otherwise empty
window. Explicitly lossy retention may prune pending records and report gaps.

### Journal byte budgets and bounded history pages

Non-shared QoS has the same optional byte policy through
`QosChannel::volatile_with_byte_budget` and
`QosChannel::persistent_with_options`/`QosJournalOptions::max_bytes`. Each record
is charged once for the journal, regardless of subscriber count. Client admission
charges the derived accepted envelope, including its added identity/progress,
not just the smaller client input. Disconnect never releases an obligation.
Shared transactional QoS reserves count capacity before output size is
known; byte budgets are not supported for that profile.

`IndexedJournalOptions::page_limits` and `QosJournalOptions::page_limits` select
`OutboxPageLimits { max_records, max_bytes }`, with positive limits. Unlike the
binary admission quota, a page's byte limit counts its **stored payload bytes**.
One oversized stored record is returned alone to ensure progress. The memory,
RocksDB and Garnet outbox implementations support the bounded API; an unsupported
provider returns `NotSupported`, never a full-history read disguised as a page.
Scoped/group wrappers preserve operation ownership and journal namespaces.

Opt-in owners retain one bounded payload page, not a map of every payload behind
the paged API. Every retained record is still checked on startup, including late
corruption and receipt/progress consistency. Normal cache misses read additional
pages. A QoS retry lookup may scan the retained window with bounded reads;
admission/output-replay receipts remain independently bounded. Shared
transactional QoS keeps an eager payload cache unless it is constructed with
`SharedStorageGroup::channel_with_page_limits` (`QosChannel::shared_with_page_limits`).

These are not constant-memory or process-RAM guarantees. Startup scans all history;
page replacement/validation has transient buffers; the provider has its own
iterator, decompression and block-cache costs; one record may exceed a limit.
Optional binary-byte accounting also keeps one size per retained record.
Page calls are not a multi-call snapshot: the journal owner must exclude foreign
writers while reconstructing or reading its history.

Limits are explicit resource-owner construction policy, not part of a pipe
definition or the persisted envelope format: applications construct these
options themselves. The `qos` and `retainedHistory` resource entries, and a
graph definition's pipes, do not store them.

**What "durable" survives:** the Rust storage interfaces expose
`StorageDurability`, which declares whether committed data survives a process
restart (the one `persistence` capability). An unknown declaration cannot
satisfy the requirement. Memory stores promise none; the RocksDB state store
(`drasi.state-store/rocksdb`) promises process restart, and `syncWrites: true`
(`RocksIndexOptions::with_sync_writes`) syncs its write-ahead log on every
commit without declaring more. It does not promise recovery after losing the
local storage. Subscriber-progress
wrappers preserve their store's declaration.

These descriptions do not change retention policy or make independent writes
atomic. Optional `RecoveryRequirement` assertions check a subscriber's entire
input path against actual component and storage declarations. They distinguish
acceptance, replay, committed processing, publication and external effects.
`recovery_report` explains incompatible components/connections and identifies the
graph revision assessed. A plugin component's recovery contract is the one the
Host derives from the Host services it is bound to (its processing service,
source progress or admission); a `durable` setting alone does not select or
prove a failure model.

An assertion is a check, not an instruction to add storage or recovery machinery.
Unknown evidence and plain subscription transports cannot satisfy it. A source
retaining input until a real atomic subscriber commits may cross a stateless,
identity-preserving intermediary using memory queues. It must use that subscriber's
actual progress resource; matching names or hidden timers are insufficient. A
second converging branch is sufficient only from a producer with an ordering
rule, through stateless relays, so that the subscriber keeps a separate entry for
each branch. Other branches are checked separately, and committed internal
processing still does not promise once-only external effects.

### QoS: shared history with independent subscribers

With optional `SharedStorageGroup`, a built-in query, durable middleware or linear
transaction can save its processing and outgoing journal appends together.
Each pipe names the graph-owned storage resource as well as its journal.
Space is reserved before processing, leaving subscribers free to acknowledge
while the producer waits. Ordinary channels retain separate transactions.
See [shared commit setup and limits](pipe-qos.md#shared-produceroutput-commits).
This is not a transaction across arbitrary components or external effects.

A `QosChannelDefinition` specifies one producer stream, capacity, volatile or
persistent storage and retention policy. It does not list subscribers. Each
graph edge uses a `QosPipeConfig` identifying its subscriber, the
`SubscriptionStart` of a new subscriber and its gap policy; binding the edge
gives a new subscriber its read position. Adding a subscriber therefore changes
only its own edge, never the channel, its resource or the other edges.

The graph validates that the grouped edges share one producer output and have
distinct subscribers. It publishes each event **once** to their shared journal.
Each subscriber has its own progress and at most one outstanding delivery.

With `Backpressure`, the slowest required subscriber determines when space can
be reclaimed. A disconnected/stopped subscriber still has an obligation.
Retirement waives it explicitly: the graph retires a subscriber when its edge
is removed, unless a direct graph mutation removes its component without
erasure (a managed deletion always erases). A retired subscriber subscribed
again starts afresh from its new edge's start.

With `PruneOldest`, a lagging subscriber either fails on a gap or explicitly
skips it. A persistent journal can therefore be deliberately lossy: durability
does not mean infinite retention.

Existing subscriber progress is preserved across rebinds, restarts and
persistent reopen. A new subscriber starts at the retained beginning
(`Earliest`), current head (`Latest`), or after a retained journal position
(`After`), when its edge first binds. This is not a request to recover already
evicted history.

Persistent publishing commits the event and acceptance metadata together.
Acknowledgement persists subscriber progress in a separate short transaction.
An identical producer retry still present in history returns its previous
receipt; changed, expired, or regressed retry data is rejected. Volatile retry
checking requires the same shared immutable event and matching context, not
merely newly constructed data that looks equal.

An optional `enable_replay` setting extends persistent retry checks to a
component's saved logical output, even when restart gives it a new transport ID.
Its bounded receipts can survive removal of already handled payloads. A changed
output, expired receipt or different producer/query generation is rejected, not
accepted again. Graph and query outputs must carry their own persistent producer
identity; channels without it use the transport-based checks.
Built-in durable producers also save the required replay-enabled destinations
before processing; that list cannot change while output is pending. It identifies
the actual journals, not just resource names. This is separate from client
admission below and does not make separate stores commit together. See
[output replay receipts](pipe-qos.md#opt-in-receipts-for-replayed-component-output).

Persistent QoS also keeps decoded retained envelopes in memory. Disk persistence
does not turn it into a disk-only buffer. `QosChannel::durability()` preserves the
constructed storage provider's failure-survival declaration; it does not infer
it from the channel's `durable` flag. See the
[QoS guide](pipe-qos.md) for construction and resource recipes.

An optional admission service lets clients register a producer session
and submit increasing event numbers into this same journal. It saves the input
and retry receipt together, rejects conflicting/expired retries, and retains
bounded receipts after handled payloads are removed. It requires actual storage
support for the selected failure scope. A Rust source can expose `SourceAdmission`
so the graph validates input and commits it directly into its outgoing QoS
channel, without a second source queue or another send. All branches must use
that channel; its bounded mailbox also handles session and receipt operations.
Stop closes queued requests, while interrupted writes require reconstruction
before their outcome is resolved. The HTTP and gRPC sources expose it through a
producer-session protocol for client-sequenced admission, and on a durable source
their standard routes commit through the source's own server-sequenced producer
before acknowledging. A source without admission keeps volatile acceptance. See the
[admission contract](pipe-qos.md#opt-in-producer-admission-rust-service)
for limits, recovery and the remaining integration boundary.

## 6. Follow one envelope through the graph

1. The producer builds validated records/change sets and emits an envelope on a
   named output, using that output's stream and a new increasing sequence.
2. The graph checks the output port, schema, stream, and sequence. It checks all
   outputs in a returned batch before forwarding that batch.
3. The pipe accepts, waits, or fails according to its policy. A receipt confirms
   acceptance only; the lossy-policy exceptions above still apply.
4. The graph receives a `Delivery`, checks its input schema and whether its
   acknowledgement matches the negotiated contract, then calls the component.
5. A continuous model may emit zero, one, or several outputs. The graph forwards them,
   calls its delivery-completion hook, and processes any declared continuations.
6. Only after that local work succeeds does the graph acknowledge the input, if
   the pipe supplied an acknowledgement.

For a reaction, successful `handle` means either **accepted** or **handled**, as
declared by the reaction. A reaction that merely enqueues work cannot be treated as
though the external effect finished. The graph rejects that
acceptance-only reaction behind an acknowledgement-requiring pipe.

For a continuous model, forwarding success means downstream **acceptance**, not that
every downstream subscriber has finished. This is why a stateful continuous model needs
its own committed state/input progress/recoverable output, not just an upstream
acknowledgement.

### Branching and merging

Ordinary fan-out sends sequentially in connection declaration order. Payloads
are shared, but a slow branch can delay later branches and the producer.
If some branches accept before another fails, the error records the prior
acceptances. There is no automatic rollback or retry of that partial fan-out.
QoS avoids repeated journal appends for its subscriber group, not the need for
explicit subscriber handling.

With persistent producer output and opt-in logical receipts, retrying after a
partial handoff can reuse an earlier branch's acceptance rather than append
again. Durable middleware, linear transactions and tracked queries save a bounded
list of required replay-enabled destinations and requeue pending output on resume.
They retry the whole batch safely within the receipt window, rather than store
each branch's completion separately. Pending output follows a replacement's new
configuration under the same component ID, ports, journal and subscriber.
Removing/changing those destinations while output is pending rejects; damaged
membership records and automatic query reset cannot erase the obligation.
Plugin continuous models that declare `Capabilities::durable_output` get the
same tracking from the Host's processing service.

For multi-input components, arrival order is the default.
`InputMergePolicy::EventTimeAcrossStreams` (a definition's `inputMerge:
eventTime`) can select among currently available heads without
reordering a producer's stream or waiting for a quiet source. Untimed heads
limit this selection; missing times are not invented. This host-level merge is
separate from the ranked pipe's shared queue.

### Failure and recovery are separate from transport

A crash after a side effect but before its handling checkpoint can cause that
effect to repeat. Durable pipes preserve work; they do not make arbitrary HTTP
calls or database writes happen exactly once.

An exactly-once input needs a lossless connection: a producer's `replay` sends
again only output it has not confirmed. Behind a `bounded` pipe, a continuous
model that feeds a reaction's exactly-once input confirms each output only once
the reaction has handled it; an exactly-once input behind a pipe that can drop
an entry it accepted (`broadcast`, or `qos` with `retention: pruneOldest`) is
refused [M1.c]. See [pipe QoS](pipe-qos.md#opt-in-operation-completion).

An uncertain durable commit returns an explicit unknown-acceptance or
unknown-acknowledgement error. Interrupted storage owners can reject further work
until awaited cleanup and reconstruction. Treating an unknown result as definite
rejection and blindly retrying is unsafe.

Queries and `TransactionModel` can atomically save input progress, state,
and recoverable output using a suitable provider. A transaction model's
internal steps exchange data directly, **without pipes between the steps**.
Its transaction does not extend across an arbitrary graph or an external service.

## 7. Closure, reconfiguration, and observation

**Close** rejects new sends and allows accepted work to drain.
**Cancel** invalidates operations promptly and may discard volatile data.
Retained/QoS cancellation does not mark unhandled journal entries as handled;
their survival still depends on the store lifetime and retention policy.
Neither action reverses work already performed.

The graph separately tracks received work still being processed. Safe draining
therefore requires both the pipe's `is_idle()` check and completion of local
processing, not just an empty queue or a metric reading. A subscriber that never
acknowledges can keep a lossless retained pipe from draining.

Rebinding creates fresh endpoints; retained resources can preserve progress.
Each binding has a version ("generation"); old handles cannot acknowledge a
replacement binding's work. Graph-owned resources are cleaned up by the graph;
borrowed resources remain their owner's responsibility. Shutdown must be awaited
to finish asynchronous cleanup.

Saving topology saves definitions and resource recipes, not queued envelopes or
processing progress. Persistent configuration and persistent data are separate.

Readiness and neighbour messages use a **separate control mechanism**, not data
envelopes sent through these pipes. A full data queue does not itself fill the
control queue, although a monopolized controller can still delay servicing it.

Bounded (including byte-bounded), broadcast, and ranked pipes expose accepted, delivered, discarded,
blocked-send, current-depth, and maximum-depth counters (`PipeMetricsSnapshot`).
These are diagnostic, not atomic proof of processing or drain completion.
Retained and QoS pipes do not supply `PipeMetricsSnapshot`; like the other pipes
they report the [queue metrics](telemetry.md#metrics) (`drasi.queue.*`), and
`QosChannel::progress()` exposes journal head, earliest retained position,
subscriber progress, retirement, and producer/source position.

<a id="8-known-limits-and-worthwhile-improvements"></a>

## 8. Contract boundaries

Admission, delivery, handover and restoration services are opt-in. They do not
automatically upgrade every connector or make a volatile pipeline recoverable.
Use the [maintainer's recovery guide](../../lib/docs/computation-graph-maintainers-guide.md#recovery-is-a-chain-of-completion-boundaries)
to follow the actual owners and completion boundaries.

| Boundary | Current meaning |
|---|---|
| Execution | Work uses graph-owned independent tasks. A multi-thread runtime can execute independent CPU work in parallel; current-thread execution remains cooperative. A shared controller does not serialize all processing. |
| Capacity | Count/encoded-byte admission quotas apply to the pipe profiles that advertise them. Payload-cache bounds are a separate policy. Component state, metadata, backend buffers and downstream work remain outside those quotas, so they are not total process-memory budgets. |
| Acknowledgements | Retained and QoS receivers support batches. Durable progress must not skip unfinished earlier work, and pipe acknowledgement is not proof of an arbitrary external effect. |
| Compatibility | Schemas require exact agreement. Conversion uses explicit components; there is no automatic stored-envelope migration. |
| Recovery | Whole-path assertions inspect declared storage and recovery capabilities. They do not enable durability or prove that a custom implementation tells the truth. A volatile ingress or acceptance-only destination can weaken the whole path. |

Known gaps and proposed changes belong only in the
[remaining-work document](../../lib/docs/computation-graph-remaining-work.md). The
[testing guide](../contributing/contributing-code/contributing-code-tests) describes execution;
foundation coverage is not whole-system qualification.

## 9. Where the implementation lives

Shared data definitions and codecs live in `drasi-contracts`; runtime
implementations remain in `drasi-lib`. The runtime re-exports the same data types
through `drasi_lib::graph`; plugins import the lightweight package directly.

| Subject | Source |
|---|---|
| Schema/record/change validation; envelopes | [data.rs](../../components/contracts/src/data.rs), [envelope.rs](../../components/contracts/src/wire/envelope.rs) |
| Ports, requirements, capability checks | [ports.rs](../../components/contracts/src/graph/ports.rs) |
| Send/receive, receipts, acknowledgement contracts | [pipe.rs](../../lib/src/graph/pipe.rs) |
| Providers/control; bounded and broadcast | [bounded.rs](../../lib/src/graph/pipe/bounded.rs), [broadcast.rs](../../lib/src/graph/pipe/broadcast.rs) |
| Ranked inputs and ordinary pipeline assembly | [ranked.rs](../../lib/src/graph/pipe/ranked.rs), [pipeline.rs](../../lib/src/graph/query/pipeline.rs) |
| Single-subscriber history and storage | [retained.rs](../../lib/src/graph/pipe/retained.rs), [retained_store.rs](../../lib/src/graph/pipe/retained_store.rs) |
| Shared subscriber history | [qos.rs](../../lib/src/graph/pipe/qos.rs) |
| Storage/plugin encoding; standard data schemas | [codec.rs](../../components/contracts/src/wire/codec.rs), [binary_codec.rs](../../components/contracts/src/wire/binary_codec.rs), [graph_codec.rs](../../components/contracts/src/wire/graph_codec.rs), [query_codec.rs](../../components/contracts/src/wire/query_codec.rs) |
| Graph checks, routing, and binding lifecycle | [engine.rs](../../lib/src/graph/engine.rs), [validation.rs](../../lib/src/graph/engine/validation.rs), [controller.rs](../../lib/src/graph/engine/controller.rs), [topology.rs](../../lib/src/graph/engine/topology.rs) |
