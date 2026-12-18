# Application components

`drasi_lib::application` contains DrasiLib's built-in application components.
They connect Rust application code directly to a DrasiLib graph in the same
process. They are not plugins: construct them in Rust and add them with
`add_component` or a component batch, or declare them in a graph definition
and supply their constructors
([Application components in a definition](#application-components-in-a-definition)).
Their receivers, callbacks and handles belong to the application and are not
configuration, so the program supplies them again whenever a component is
constructed again. They implement the
[in-process component contract](component-contract.md).

| Component | Role |
|---|---|
| `ApplicationSource` (with `ApplicationSourceHandle` and `PropertyMapBuilder`) | Publishes application graph changes |
| `ApplicationReaction` | Receives a producer's output through a channel or callback |
| `ApplicationBootstrapProvider` | Supplies application-owned data to a query's initial snapshot |

A component you construct yourself carries the UUID you gave it, so adding it
requires an instance built with `with_allow_external_component_ids(true)`. A
component declared in a definition gets the UUID DrasiLib assigns.

## Application components in a definition

A definition declares an application component with the kind of its role:
`drasi.source/application`, `drasi.continuous-model/application`,
`drasi.reaction/application`, `drasi.bootstrap-provider/application` or
`drasi.service/application` (implementation `1`, configuration version `1`).
DrasiLib registers these kinds itself. The component's stored specification
holds no object and does not name the component: only the stream of each
output port (`streams`) and the resources it binds. Whenever the graph
creates the component, the kind's factory calls the constructor the program
supplies under the component's current name, so a rename changes nothing
stored but the name. The definition's rules for these entries
(ports, `stateStore`, `identity`, `admission`, `delivery`, `completion`) are
in [Graph definition](graph-definition.md#application-components).

| API | Behavior |
|---|---|
| `DrasiLibBuilder::with_application_component(name, constructor)` | Supplies the constructor of the component `name`. `build` refuses a declared application component with no constructor, and a constructor for a name the configuration does not declare |
| `DrasiLib::supply_application_component(name, constructor)` | Supplies a constructor to a built instance: for a definition applied later, or to replace the one DrasiLib calls at the next creation. Returns `drasi_lib::Result`: an invalid name is `DrasiError::InvalidConfig` ("invalid application component name: …"), an uninitialized instance `DrasiError::InvalidState` |
| `ApplicationConstructor` | `construct(ApplicationContext) -> anyhow::Result<ConstructedComponent>`; a closure `Fn(ApplicationContext) -> anyhow::Result<ConstructedComponent>` is one. `snapshot_input()` (default `false`) says whether a reaction's input is a snapshot input |
| `snapshot_input(constructor)` | Wraps a reaction's constructor so that its input is a [snapshot input](#snapshot-input-start-from-the-inputs-current-contents) |
| `ApplicationContext` | What DrasiLib assigned and bound: `name`, `component_id`, `instance_id`, `graph_id`, `streams` (and `stream(port)`), `admission` (the `SourceAdmission` of a source's journal), `state_store` (the store the component names; for a reaction with `delivery`, its delivery store), `identity`, and `descriptor()` |

Build the component for its context: `ApplicationSource::channel_for` or
`durable_for`, `ApplicationReaction::channel_for` or `callback_for`. It must
have the context's descriptor, or the creation fails for good; a reaction must
also complete as its definition's `completion` says (`accepted` for a channel
reaction, `handled` for a callback). A constructor error fails that creation,
and the graph retries it. So does a missing constructor: "`…` requires an
application component of the program [R3]; the program supplies no
constructor for `…`: supply one (`DrasiLibBuilder::with_application_component`)".

## Application source

### Volatile channel input

`ApplicationSource::channel(construction_scope, graph_id, id, stream,
capacity)` returns a source fed through a bounded, volatile channel, and the
`ApplicationSourceHandle` the application sends changes with. The graph polls
the source itself, with no forwarding task or second graph.
`ApplicationSource::channel_for(&context, capacity)` builds the same source
for a definition's component, with its IDs and its `out` stream.

```rust,ignore
use std::num::NonZeroUsize;
use drasi_lib::application::ApplicationSource;
use drasi_lib::graph::{ComponentBatch, ComponentId, StreamId};

let (source, handle) = ApplicationSource::channel(
    "my-instance",            // the owning instance's ID
    ComponentBatch::GRAPH_ID, // the ID of the instance's graph
    ComponentId::generate(),
    StreamId::try_new("input/out")?,
    NonZeroUsize::new(64).unwrap(),
)?;
let output = source.output();
// Add `source` to the graph and bind `output` to the same "input/out" stream.
```

Handles can be cloned. They send raw changes (`send`, `send_batch`) or build
them (`send_node_insert`, `send_node_update`, `send_relation_insert`,
`send_delete`, with properties from `PropertyMapBuilder`); element references
use the source's ID as their namespace. Handles accept input before startup
and while stopped, and apply backpressure at the configured capacity. A send
to a dropped source fails ("application source … is not receiving: its
channel is closed"). Stop and start keep the queued input and the emission
sequence. A cancelled read leaves the next event queued; an encoding
failure keeps the event for inspection and recovery. `with_properties` sets
the properties the source reports in its runtime information. Supply the
owning instance's ID as the construction scope, and the graph's ID. The
source's output identity is volatile: the graph assigns its incarnation at
start (`StartContext::output_incarnation`), a new one for each constructed
source, kept across a soft restart and never presented as a restart-stable
identity.

This constructor is explicitly **volatile**. It does not claim WAL durability or
process-restart replay. Use the separate durable constructor below when input
acceptance must survive the configured failure scope.

### Durable input

`ApplicationSource::durable(id, admission)` binds an existing
`SourceAdmission` service; `ApplicationSource::durable_for(&context)` binds
the journal a definition's `admission` names. The graph owns acceptance,
producer sessions, retry receipts, replay and retention through the
persistent QoS channel. The application source adds no second WAL,
publication task or pruning worker.

Given an admission-enabled persistent `QosChannel`, bind its service to the source:

```rust,ignore
use drasi_lib::graph::{PortId, SourceAdmission};
use drasi_lib::application::ApplicationSource;

let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
let source = ApplicationSource::durable(admission.component_id().clone(), admission.clone())?;
let output = source.output();
```

The admission identity must name this source and its `out` port ("application
admission must own this source's out port") and be persistent ("durable
application admission requires a persistent producer identity"); the source
takes its construction scope, graph and stream from it. Every outgoing edge
must use this same channel, not another journal with equivalent settings or a
memory-only bypass.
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

**Only admission needs an activation.** `admit` and `admit_wait` (and their
`admit_message` forms) are refused before the graph activates the source and
while it is stopped (`PipeError::Closed`); once the source's start is
requested, `SourceAdmission::wait_active` waits for the activation. This
differs from the volatile handle, which buffers while stopped. Registering
and retiring producers, `producer_status` and `admission_receipt` are
answered whenever the channel is open, including while the source is paused
or stopped, so a client can resolve an uncertain outcome. A soft restart
keeps sessions and receipts; a persistent reopen keeps accepted input and its
producer identity. Retrying a retained sequence with identical content
returns the same receipt without appending again; changed content is refused
(`AdmissionRejection::PayloadConflict`). Resolve unknown acceptance with the
same session and sequence before advancing; only a definite rejection such as
`Busy` permits a new submission attempt.

Receipts prove input acceptance for the channel's configured failure scope, not
query completion or an application's external side effect. Durable callers use
the admission service; `handle()` returns `None` in this mode.

The graph erases a graph-owned journal with its source: its accepted input,
producer sessions and receipts. Removing the components of a borrowed journal
neither shuts it down nor erases its receipts: a new admission binding
(`SourceAdmission::new` on the same channel) can use it again, while the old
component and admission handles stay inactive. Removing a connection, or a
source together with its stopped subscriber, does not wait for the
subscriber: what it has not read is erased with it. Retiring a producer
(`retire_producer`) is refused (`AdmissionRejection::PendingObligations`)
while a subscriber has not handled the producer's input, and never drops a
subscriber's obligation. A retired session is gone (`SessionExpired`), and its
tokens stay invalid even if the producer's UUID is registered again.

## Application reaction

Application reactions are Rust objects whose receiver or callback belongs to
the application. A definition declares one with `kind:
drasi.reaction/application` and a `completion`; the program's constructor
builds it with its receiver or callback (`channel_for`, `callback_for`).
`with_properties` exposes application metadata as the reaction's
configuration, which makes it inspectable; it does not make the receiver or
callback serializable or reconstructible. Without it, the reaction has no
configuration ("application reaction has no declared configuration
metadata").

### Delivery modes

`ApplicationReaction` implements `Component` and `Reaction` directly. It has
one input, `in`, with an explicit schema (and, with a snapshot input, the
bootstrap input `bootstrap`), and no processor task, subscription forwarder,
adapter, journal or automatic recovery service. Connect it to any output with
the same full schema; input with another schema is refused
(`ApplicationReactionError::SchemaMismatch`).

| Mode | Successful handling means | Ownership |
|---|---|---|
| `channel(id, schema, NonZeroUsize)`, `channel_for(&context, NonZeroUsize)` | **Accepted** into the bounded application queue, not processed by the application | Application owns the returned receiver (a `tokio::sync::mpsc::Receiver`, which cannot be cloned) |
| `callback(id, schema, handler)`, `callback_for(&context, handler)` | **Handled**: the returned callback future completed successfully | Graph invokes and awaits one callback at a time |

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
receives only what its producer publishes after it starts, or first its
inputs' current contents when it has a snapshot input. Stop does not drain or
close the application-owned queue. Queued values and the receiver survive a
soft component restart; explicitly close or drain the receiver when done. A
closed receiver produces a typed error (`ApplicationReactionError::ReceiverClosed`),
never successful delivery, and a reaction whose receiver is closed does not
start.

Callbacks receive `InputEnvelope`, including its unchanged event, metadata and
context. They must cooperate with the async runtime and retain any submitted
work until it completes. No callback task is spawned by the reaction. If graph
processing is cancelled, the reaction retains the **same** callback future and
resumes it during cleanup. A cancelled or timed-out stop retains that work and
blocks restart (`ApplicationReactionError::CleanupRequired`). Callback errors
preserve their original causes; a panic poisons the binding permanently
(`CallbackPoisoned`), requiring component replacement after cleanup.

An application reaction has no `onPermanentFailure` setting: its declaration
claims no relational facts (`ComponentDescription::undeclared`), so it always
stalls. A callback error with a permanent `DeliveryFailure` class records a
terminal failure on the node, which then receives nothing more until an
operator acts; any other callback error is retried
([errors](errors.md#failure-kinds)).

Neither mode promises durable or exactly-once external effects. `Handled` does
not make a callback's remote writes transactional, and returning after merely
queuing work confirms only that queuing. The graph refuses to hand a channel
reaction input whose pipe needs an acknowledgement of completed handling
("acceptance-only reaction cannot acknowledge completed handling"), and
refuses a change that promises a handled drain through one ("cannot promise
handled drain through an acceptance-only reaction"). Recovery evidence
remains unknown unless a separate, properly integrated service supplies it.

### Snapshot input: start from the inputs' current contents

Query results leave DrasiLib only through a reaction; outside tests
(`output_catalogue`, feature `test-support`), DrasiLib has no direct results
read or subscription. A reaction that keeps a view of its inputs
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
Its declaration requires `startingState` of its inputs' producers
([capabilities](capabilities.md#standard-kinds)). A reaction without a
snapshot input receives only changes made after it starts.

#### Covered changes: act on every change

Skipping the changes the starting state covers is right for a reaction that
keeps a view, but a reaction that acts on every change, such as one that makes
a call each time a row joins, needs those transitions too. After a crash, a
row that left and joined again shows in the starting state as if it had never
left. Such a reaction asks for the covered changes as well:

```rust,ignore
snapshot_input(|context: ApplicationContext| {
    let reaction = ApplicationReaction::callback_for(&context, handle)?.with_covered_changes();
    Ok(ConstructedComponent::reaction(Box::new(reaction)))
})
```

At every start it still receives the starting state first, on `bootstrap`.
The changes the starting state covers then arrive in order on the input port
`covered` (`drasi_lib::application::COVERED_PORT`), and the changes after them
on `in`. A covered change had already happened when the starting state was
read, so act on it as a transition, but do not apply it to a view the starting
state replaced. Check it against what the reaction has stored: a change it
handled just before a crash can arrive again.

Which changes arrive depends on the pipe. Over a persistent `qos` pipe with
`completion: handled`, a restart gives the reaction again every change it had
not confirmed, so it misses none: those the starting state covers arrive on
`covered`, and at a first start, so do any changes the pipe held from before
it. Over a memory pipe, the changes the process held are lost with it, and
only the starting state reflects them.

### Query wiring

Queries a graph definition declares (`drasi.continuous-model/query` continuous models),
`DrasiLib::add_continuous_model` declarations and explicit query pipelines all create query
components in the instance graph with declared `out` ports.
Connect using the actual query component ID and its port, not a private graph.
The following example assembles a query pipeline on an initialized instance,
built with `with_allow_external_component_ids(true)`, that has a source named
`source`. A pipeline's query names its inputs by ID (`with_input_by_id`):
the pipeline binds them to graph outputs as it is built.

```rust,ignore
use drasi_lib::{ComponentName, Query, graph::*};

let application = ComponentId::try_new("f3575e54-d6d6-4b5c-90de-44858521dbe0")?;
let query = ComponentId::derive_owned(&application, "q1")?;
let source = drasi.component_by_name(&ComponentName::try_new("source")?)?;
let pipeline = drasi.pipeline()?
    .graph_source(Endpoint::new(source.id().clone(), PortId::try_new("out")?))?
    .query(
        Query::cypher(ComponentName::try_new("q1")?)
            .query("MATCH (p:Person) RETURN p.name AS name")
            .with_input_by_id(source.id().clone())
            .enable_bootstrap(false)
            .build()
            .with_assigned_id(query.clone()),
    )
    .build()?;
drasi.add_components(pipeline).await?;
```

Create the reaction with `QueryChangeCodec::schema().descriptor().clone()` and
capture its input endpoint (`reaction.input()`) before moving it. Add it with
its connection in one batch (`ComponentBatch::builder().reaction(name,
Box::new(reaction)).connect(EdgeDefinition::new(output, input), pipe)`), or
add it alone with `add_component(ComponentAddition::new(name,
ConstructedComponent::reaction(Box::new(reaction))))` and then connect
`q1/out` to its input with `graph_control()?.connect(...)`. **Connect before
awaiting creation**: an unbound input can keep the component from being
created. Check the connection report, start the instance, and await the
reaction handle's `wait_started()` with a deadline you choose before sending
input.

The [compiled registration example](../../lib/src/application/reaction.rs) shows the exact APIs;
[real-query tests](../../lib-integration-tests/tests/application_reaction.rs) run both delivery modes against a
query, and a snapshot input that starts from the query's current results at
every start. Use `QueryChangeCodec` to read query metadata and decode row
changes from envelopes.

The callback and receiver are external Rust bindings, not serializable
configuration or FFI values. Reconstructing a graph must explicitly supply them.

## Application bootstrap provider

`ApplicationBootstrapProvider` implements `SubscriberBootstrapProvider`. It
supplies application-owned, in-memory graph data to a query's initial snapshot.

## Create and attach a provider

```rust,ignore
use std::sync::Arc;
use tokio::sync::RwLock;
use drasi_core::models::SourceChange;
use drasi_lib::application::ApplicationBootstrapProvider;
use drasi_lib::{ComponentName, Query, graph::*};

let stored = Arc::new(RwLock::new(Vec::<SourceChange>::new()));
// Populate `stored` with the application's authoritative initial graph data.
let bootstrap = Arc::new(
    ApplicationBootstrapProvider::with_shared_data(stored.clone())
        .with_stream(StreamId::try_new("people/bootstrap")?)
        .with_node_labels(vec!["Person".into()])
        .with_relation_labels(vec!["KNOWS".into()]),
);
let pipeline = drasi.pipeline()?
    .graph_source(Endpoint::new(source_id.clone(), PortId::try_new("out")?))?
    .query_bootstrap(&query, bootstrap)?
    .query(
        Query::cypher(ComponentName::try_new("people")?)
            .query("MATCH (p:Person) RETURN p.name AS name")
            .with_input_by_id(source_id.clone())
            .build()
            .with_assigned_id(query.clone()),
    )
    .build()?;
drasi.add_components(pipeline).await?;
```

`PipelineBuilder::query_bootstrap(&query_id, provider)` binds the provider as
the query's `bootstrap` resource (`QueryBootstrapResource`). The query must
load initial data (`enable_bootstrap`, `true` by default) and name its inputs
by ID ("explicit query bootstrap requires enabled bootstrap and input
bindings"). Live application-source input does **not** populate or maintain
this data. The application must update or rebuild its snapshot data
deliberately.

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
by live changes declares a snapshot input; other reactions receive only
subsequent graph output.

## Tests and examples

```bash
cargo test --locked -p drasi-lib application::
cargo test --locked -p drasi-lib --test lifecycle application_reaction_lifecycle
cargo test --locked -p lib-integration-tests --test application_reaction --test drasi_application --test application_host --test application_admission
cargo run --locked -p drasi-examples --example graph_runtime
```

The developer guide's [application view chapter](../../lib/docs/developer-guide/README.md#4-maintain-an-application-view)
builds an application around these components.
