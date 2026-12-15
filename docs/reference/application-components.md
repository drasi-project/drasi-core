# Application components

`drasi_lib::application` contains DrasiLib's built-in application components.
They connect Rust application code directly to a ComputationGraph in the same
process. They are not plugins: construct them in Rust, add them with
`add_component` or a component batch, and supply the external
receiver, callback or handle again when reconstructing a graph.

| Component | Role |
|---|---|
| `ApplicationSource` (with `ApplicationSourceHandle` and `PropertyMapBuilder`) | Publishes application graph changes |
| `ApplicationReaction` | Receives a producer's output through a channel or callback |
| `ApplicationBootstrapProvider` | Supplies application-owned data to a query's initial snapshot |

## Application source

### Volatile channel input

`ApplicationSource::channel` provides bounded, volatile input directly to
ComputationGraph. It reuses `ApplicationSourceHandle` and its graph-value builders,
and the graph polls that input itself, with no forwarding task or second
graph.

```rust
use std::num::NonZeroUsize;
use drasi_lib::graph::StreamId;
use drasi_lib::application::ApplicationSource;

let (source, handle) = ApplicationSource::channel(
    "my-instance",
    "my-graph",
    "input",
    StreamId::try_new("input/out")?,
    NonZeroUsize::new(64).unwrap(),
)?;
let output = source.output();
// Add `source` to the graph and bind `output` to the same "input/out" stream.
```

Handles can be cloned, accept input before startup and while stopped, and apply
backpressure at the actual configured capacity. Stop/start preserves the queued
input and emission sequence. Cancelled reads do not consume the next event;
encoding failures retain the admitted event for inspection/recovery.
Custom immutable properties can be supplied with `with_properties`.
Supply the actual owning instance/construction scope and graph ID. Each
constructed source has a fresh volatile producer incarnation, retained across
soft restarts but never presented as a restart-stable durable identity.

This constructor is explicitly **volatile**. It does not claim WAL durability or
process-restart replay. Use the separate durable constructor below when input
acceptance must survive the configured failure scope.

### Durable input

`ApplicationSource::durable` binds an existing `SourceAdmission` service.
The graph owns acceptance, producer sessions, retry receipts, replay and retention
through the existing persistent QoS channel. The application source adds no second
WAL, publication task or pruning worker.

Given an admission-enabled persistent `QosChannel`, bind its service to the source:

```rust,ignore
use drasi_lib::graph::{ComponentId, PortId, SourceAdmission};
use drasi_lib::application::ApplicationSource;

let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
let source = ApplicationSource::durable("input", admission.clone())?;
let output = source.output();
```

The configured admission identity must name this source, its actual construction
scope/graph and its `out` port/stream. Every outgoing edge must use this same
channel, not another journal with equivalent settings or a memory-only bypass.
See [graph-owned source binding](pipe-qos.md#graph-owned-source-binding)
for channel configuration and lifecycle requirements.

After the graph activates the source, producers submit graph-change
envelopes through the retained service:

```rust,ignore
let application = ComponentId::try_new("35b53f3e-8373-49ab-b7dc-cd2072429890")?;
let producer = ComponentId::derive_owned(&application, "client")?;
let session = admission.register_producer(producer).await?;
let receipt = admission.admit(&session, 1, &envelope).await?;
```

**Durable calls reject before activation and while stopped.** This deliberately
differs from the volatile handle's stopped-buffering behavior. Soft restart
preserves sessions and receipts; persistent reopen preserves accepted input and
its producer identity. Retrying a retained sequence with identical content returns
the same receipt without appending again. Changed content is a conflict. Resolve
unknown acceptance with the same session and sequence before advancing; only a
definite rejection such as `Busy` permits a new submission attempt.

Receipts prove input acceptance for the channel's configured failure scope, not
query completion or an application's external side effect. Durable callers use
the admission service; `handle()` returns `None` in this mode.

Live graph removal does not bypass queued-work drain. An attempted removal with
unhandled input retains the nodes, journal and subscriber obligations; drain the
input before retrying. Removing stopped, drained components does not shut down a
borrowed journal or erase its producer receipts. A new admission binding can reuse
that journal, while the old component/admission handles remain inactive.
Producer retirement is separate: it rejects pending subscriber obligations and
invalidates the old session even if the producer name is registered again.

## Application reaction

Application reactions are host-linked Rust objects whose receiver or callback
belongs to the application. No YAML factory can supply an application-owned
callback. A reaction may expose explicitly supplied application metadata with
`with_properties`. This makes the properties inspectable; it does not serialize
or make the receiver/callback reconstructible. Without supplied metadata,
configuration remains unavailable.

### Delivery modes

`ApplicationReaction` implements `Component` and `Reaction`
directly. It has one `in` port with an explicit schema and no processor task,
subscription forwarder, Reaction trait adapter, journal, or automatic recovery service.
Connect it to any output with the same full schema.

| Mode | Successful handling means | Ownership |
|---|---|---|
| `channel(id, schema, NonZeroUsize)` | **Accepted** into the bounded application queue, not processed by the application | Application owns the returned single-consumer receiver |
| `callback(id, schema, handler)` | **Handled**: the returned callback future completed successfully | Graph invokes and awaits one callback at a time |

The pipe and application channel have separate, explicit capacities. A full
channel backpressures; cancelling a capacity wait publishes nothing. A stop
does not wait for an application that is not reading, and loses nothing
because of it. A stop of the reaction interrupts the delivery its full
channel cannot take: nothing is confirmed for it, and the reaction hands it
over, then the rest of its pipe, when it starts again. A stop of a producer
(for example the query) abandons the send the reaction cannot take, and the
producer publishes it again when it starts. Channel mode completes on
acceptance, so it reads only memory pipes (a durable pipe requires explicit
acknowledgement): at shutdown what the channel has not accepted goes with the
process, like any change in a memory pipe, and the next instance's reaction
starts at its producer's live position, or with its inputs' current contents
when it has a snapshot input. Stop does
not drain or close the application-owned queue. Queued values and the receiver
survive a soft component restart; explicitly close/drain the receiver when done.
A closed receiver produces a typed error, never successful delivery.

Callbacks receive `InputEnvelope`, including its unchanged event, metadata and
context. They must cooperate with the async runtime and retain any submitted
work until it completes. No callback task is spawned by the reaction. If graph
processing is cancelled, the reaction retains the **same** callback future and
resumes it during cleanup. A cancelled or timed-out stop retains that work and
blocks restart. Callback errors preserve their original causes; a panic poisons
the binding permanently, requiring component replacement after cleanup.

Neither mode promises durable or exactly-once external effects. `Handled` does
not make a callback's remote writes transactional, and returning after merely
queuing work confirms only that queuing. Channel mode rejects completed-handling
acknowledgement claims. Recovery evidence remains unknown unless a separate,
properly integrated service supplies it.

### Snapshot input: start from the inputs' current contents

Query results leave DrasiLib only through a reaction; DrasiLib has no direct
results read or subscription. A reaction that keeps a view of its inputs
declares a **snapshot input**, as a plugin reaction does: wrap its constructor
in `drasi_lib::application::snapshot_input` and declare it in a definition
(`kind: drasi.reaction/application`, `completion: handled` or `accepted`).

```rust,ignore
use drasi_lib::application::{snapshot_input, ApplicationContext, ApplicationReaction};
use drasi_lib::graph::ConstructedComponent;

let core = DrasiLib::builder()
    .with_component_factories(factories)
    .with_application_component(
        "alerts",
        snapshot_input(|context: ApplicationContext| {
            let (reaction, receiver) = ApplicationReaction::channel_for(&context, capacity)?;
            hand_to_application(receiver);
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        }),
    )
    .with_definition_yaml(definition) // reactions: alerts: {kind: drasi.reaction/application, completion: accepted, inputs: [high-temp]}
    .build()
    .await?;
```

At every start, before any change, the reaction receives each input's current
contents: exactly one envelope per input stream, on the input port `bootstrap`,
holding the input's whole contents (an empty input gives an empty envelope).
It replaces what the reaction holds for that input. The reaction then receives
on `in` only the changes those contents do not already cover, so a restart
neither duplicates nor loses a change. Use `ApplicationReaction::channel_for`
or `callback_for` so the reaction takes the descriptor its declaration gives it.
A reaction without a snapshot input receives only changes made after it starts.

### Query wiring

Queries a graph definition declares (`drasi.continuous-model/query` continuous models),
`DrasiLib::add_continuous_model` declarations and explicit query pipelines all create query
components in the instance graph with declared `out` ports.
Connect using the actual query component ID and its port, not a private graph.
The following example explicitly assembles a query pipeline on an
initialized, not-yet-started instance with a source named `source`:

```rust,ignore
use drasi_lib::{Query, graph::*};

let application = ComponentId::try_new("f3575e54-d6d6-4b5c-90de-44858521dbe0")?;
let query = ComponentId::derive_owned(&application, "q1")?;
let source = drasi.component_by_name("source")?;
let pipeline = drasi.pipeline()?
    .graph_source(Endpoint::new(
        source.id().clone(),
        PortId::try_new("out")?,
    ))?
    .query(Query::cypher("q1")
        .query("MATCH (p:Person) RETURN p.name AS name")
        .from_input("source")
        .enable_bootstrap(false)
        .build()?
        .with_assigned_id(query))
    .build()?;
drasi.add_components(pipeline).await?;
```

Create the reaction with `QueryChangeCodec::schema().descriptor().clone()`.
Add it using `add_component(ComponentAddition::new(
ConstructedComponent::reaction(Box::new(reaction))))`, then connect
`q1/out` to `reaction.input()` using `graph_control()?.connect(...)`.
Capture the input endpoint before moving the reaction. **Connect before awaiting
creation**: an unbound input can legitimately keep the node uncreated.
Check the connection report, start the instance, and await the reaction handle's
`wait_started()` with a caller-selected deadline before sending input.

The [compiled registration example](../../lib/src/application/reaction.rs) shows the exact APIs;
[real-query tests](../../lib-integration-tests/tests/application_reaction.rs) demonstrate both delivery modes and three
reaction-only restarts without restarting the source. Use `QueryChangeCodec`
to read query metadata and decode row changes from envelopes.

The callback and receiver are external Rust bindings, not serializable
configuration or FFI values. Reconstructing a graph must explicitly supply them.
These components are independent of the `drasi-reaction-application` Reaction
plugin and its configuration, callbacks and Server registration.

## Application bootstrap provider

`ApplicationBootstrapProvider` implements `SubscriberBootstrapProvider`. It
supplies application-owned, in-memory graph data to a query's initial snapshot.

## Create and attach a provider

```rust,ignore
use std::sync::Arc;
use tokio::sync::RwLock;
use drasi_core::models::SourceChange;
use drasi_lib::application::ApplicationBootstrapProvider;
use drasi_lib::graph::{ContinuousQueryModel, StreamId};

let stored = Arc::new(RwLock::new(Vec::<SourceChange>::new()));
// Populate `stored` with the application's authoritative initial graph data.
let bootstrap = Arc::new(
    ApplicationBootstrapProvider::with_shared_data(stored.clone())
        .with_stream(StreamId::try_new("people/bootstrap")?)
        .with_node_labels(vec!["Person".into()])
        .with_relation_labels(vec!["KNOWS".into()]),
);
let query = ContinuousQueryModel::new(definition, indexes)
    .await?
    .with_bootstrap(bootstrap);
```

Attach the provider to the query, not to an old Source-plugin bootstrap setter.
Live application-source input does **not** automatically populate or maintain
this data. The application must update or rebuild its snapshot data deliberately.

## Data ownership and configuration

| API | Behavior |
|---|---|
| `new()` / `default()` | Create an empty, isolated data vector |
| `with_shared_data(data)` | Use the application's `Arc<RwLock<Vec<SourceChange>>>` |
| `builder().with_shared_data(data).build()` | Build the same shared-data provider |
| `with_stream(stream)` | Set the snapshot stream; the default is `application/bootstrap` |
| `with_node_labels(labels)` | Include nodes matching any listed label; empty includes all nodes |
| `with_relation_labels(labels)` | Include relations matching any listed label; empty includes all relations |
| `store_insert_event(change)` | Append an insert; other change variants are not stored by this helper |
| `stored_events()` | Copy the currently stored changes |
| `clear_stored_events()` | Clear the application's provider data for later snapshots |

The shared vector can contain insert, update and delete changes. Inserts and
updates use their element's node/relation filter; deletes match either selected
label set, or all labels when both filters are empty. Future notifications are
not bootstrap data and are excluded.

There is no automatic deduplication, pruning or capacity limit. Applications own
those policies and must not treat an append-only list of historical inserts as
an automatically maintained current-state snapshot.

## Snapshot and lifecycle contract

Each `snapshot()` captures a stable copy of the current vector. Changes made
afterward affect subsequent snapshots, not the returned one. Encoding is lazy,
one record at a time as the query polls the stream; no writer lock is held during
streaming and no worker or forwarding task is spawned.

Envelopes have consecutive snapshot-local sequence numbers. Invalid
timestamps or encoding failures remain errors in the stream. Empty data yields
an empty snapshot, not invented records.

The provider does not own live-source progress and returns no fabricated
watermark or source checkpoint. The application must coordinate its snapshot
with the live input when that boundary matters. Data is memory-only and does
not survive process restart unless the application reconstructs it.

Bootstrap initializes the query's result snapshot. It does not emit those rows
as live reaction events. A reaction that needs the initial result set followed
by live changes declares a snapshot input; other reactions consume only
subsequent graph output.

## Tests and examples

```bash
cargo test --locked -p drasi-lib application::
cargo test --locked -p drasi-lib --test application_reaction_lifecycle
cargo test --locked -p lib-integration-tests --test application_reaction --test drasi_application --test application_host --test application_admission
cargo run --locked -p drasi-lib --example graph_runtime
```

The developer guide's [application view chapter](../../lib/docs/developer-guide/README.md#4-maintain-an-application-view)
builds an application around these components.
