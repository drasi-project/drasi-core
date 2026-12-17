# Glossary

The words Drasi uses for its components and their roles. Code, plugin kinds,
packaging, metrics and documentation use these words and no synonyms.

## Design names

**Computation Graph.** The design these documents describe. Write it as two
words in title case; code identifiers keep their own spelling.

**Component Graph.** The earlier design of DrasiLib, compared with the
Computation Graph in
[Component Graph and Computation Graph](../lib/docs/componentgraph-vs-computationgraph.md).
Write it as two words in title case.

## Plugin, kind, role, component and publisher

**Plugin.** A library that registers one or more factories. Each factory
implements a kind; one plugin can supply several kinds, including kinds of
different roles. A plugin is not a running component. Its Cargo package,
published name and kinds are separate identifiers
([packaging](identifiers.md#plugin-packaging)). The built-in bridge
(`drasi-bridge`) registers its kinds through the plugin SDK but is DrasiLib
infrastructure that a host links statically, not a plugin.

**Host.** "The Host", with a capital H, is the Host SDK code
(`drasi-host-sdk`) in the host program: it loads plugins, binds their
services and drives their components. A lowercase "host" is the host
program, the application that embeds DrasiLib.

**Kind.** An implementation identifier, written `<publisher>.<role>/<name>`,
such as `drasi.source/postgres-changes` or `drasi.continuous-model/query`.
It is the `kind` in a definition, factory metadata, events, logs and
inspection. The implementation version is separate. There is no second
semantic-kind enumeration.

**Role.** What an implementation does. `drasi_contracts::Role` has eight
values: source, bootstrap provider, continuous model, reaction, service,
state store, secret store and identity provider. `ComponentRole` is the
five graph-component roles; `ResourceRole` is the three resource roles.
Kinds and package names write roles in kebab-case; JSON/YAML role values
write them in camelCase (`continuous-model` versus `continuousModel`).

**Component.** A running or declared instance of a graph-component kind,
with its own ID, name and lifecycle. A program may also construct a component
without a factory; inspection then has no kind string. A state store, secret
store or identity provider is a resource, not a graph component.

**Publisher.** The owner of a kind's namespace, the part before the dot.
`drasi` publishes the kinds this repository ships; another publisher can name
its own kinds without adding a role. A publisher is not a plugin family.

## Components and resources

**Source.** A component that brings changes into the graph from an external
system (a database's change feed, an HTTP endpoint, an OpenTelemetry
collector). Its role is `ComponentRole::Source`; its plugins are
`drasi-source-*` crates in `components/sources/`.

**Bootstrap provider.** A component that serves the starting state (a
snapshot) a subscriber needs before it can apply live changes. It has no data
ports; it answers addressed bootstrap requests per session. Its role is
`ComponentRole::BootstrapProvider`; its plugins are `drasi-bootstrap-provider-*`
crates in `components/bootstrap-providers/`. Not "bootstrapper" or
"initial-data provider".

**Starting state.** The current contents a subscriber starts from before it
applies live changes: a bootstrap provider's snapshot, or a producer's
output snapshot. An output that can give it provides `startingState`
(`Capability::StartingState`), and an input's `initialState` says whether it
takes starting state, overriding the component's `bootstrap`. An output
whose starting state is its input's, read through the component, declares
that with `ComponentDescription::with_relayed_starting_state` and gives
starting state only when every producer of that input does. A plugin
reaction receives its starting state through its `SnapshotReader`. Not
"starting data".

**Continuous Model.** A component that keeps its state up to date from the
changes on its inputs and writes changes on its outputs when that state
changes (`ComponentRole::ContinuousModel`, role string `continuousModel`). A
graph definition lists them under `continuousModels`; their plugins are
`drasi-continuous-model-*` crates in `components/continuous-models/`. Write "a
continuous model" in running text and "Continuous Model" in titles and when
naming the concept. Not "transformer".

**Derived names.** A specific kind of continuous model takes a derived name:
**Continuous Query** (`drasi.continuous-model/query`), **Continuous Policy**
(`drasi.continuous-model/policy`), **Continuous Optimizer**
(`drasi.continuous-model/optimizer`), **Continuous View** (`drasi.continuous-model/view`),
**Continuous Arithmetic** (`drasi.continuous-model/arithmetic`), **Continuous
Geometry** (`drasi.continuous-model/geometry`), **Continuous Scheduler**
(`drasi.continuous-model/scheduler`) and **Continuous Middleware**
(`drasi.continuous-model/middleware`, `drasi.continuous-model/stateful-middleware`). Text about
one kind uses its derived name, or the short form ("query", "policy"); only
text about the role in general says "continuous model". The built-in models
(`drasi.continuous-model/transaction`, `drasi.continuous-model/transactional-middleware`,
`drasi.continuous-model/source-time-merge`) are named
by what they do: the transaction model, the middleware model, the source time
merge model.

**Continuous Query.** A continuous model that evaluates a Cypher or GQL query
and emits result changes. It executes as `ComponentRole::ContinuousModel` and
sets its descriptor's Continuous Query flag
(`ComponentDescriptor::with_continuous_query`, `is_continuous_query()`).
A plugin sets `Capabilities { continuous_query: true, .. }`; only a
continuous model may do so. JSON writes `continuous_query` only when true.
There is no query role: query logs and events have role `continuousModel`.
"Query" alone means a
Continuous Query. DrasiLib manages it through the same continuous-model API as
every other kind (`add_continuous_model` with a `QueryConfig`).

**Reaction.** A component that delivers its inputs to something outside the
graph (an HTTP endpoint, a database procedure, a log) and has no outputs. Its
role is `ComponentRole::Reaction`; its plugins are `drasi-reaction-*` crates in
`components/reactions/`, with kinds such as `drasi.reaction/http`
([identifier grammar](identifiers.md#factory-kinds)). Not "sink".

**Delivery reaction.** A reaction that the Host hands one operation at a
time: it declares `HostServices::delivery_reaction`
(`DeliveryReactionMode::External` or `Transactional`), and its declared
input guarantee selects how the Host delivers. The Host's `DeliveryRunner`
records exactly-once deliveries only: it keeps their delivery progress and
resumes a retried input at its first unfinished operation. A continuous model
that feeds an exactly-once input over a lossless in-memory pipe confirms each
output only once the reaction has handled it, so its `replay` covers a crash,
and a pipe that can drop accepted entries cannot carry that input
([pipe QoS](reference/pipe-qos.md#opt-in-operation-completion)). An
at-least-once delivery keeps no Host record: the destination's own cursor
deduplicates, and a retried input starts again at its first operation. The
stored-procedure reactions offer it (`deliveryGuarantee: atLeastOnce`).
Examples: `drasi.reaction/http-delivery`, `drasi.reaction/grpc-delivery`,
`drasi.reaction/postgres-storedproc`.
Every other reaction acknowledges its own inputs.

**Subscriber.** A component that receives another component's output
through a connection, together with the producer's view of it: its input
progress, catch-up and bootstrap session (`ConnectionKey.subscriber`,
`waitForSubscribers`). A query subscribes to sources; a reaction subscribes to
the components it reads; a bootstrap provider serves one subscriber per
session. Use "subscriber" for this, not "reader" or "consumer".

**Reader.** Something that reads a snapshot: a bounded, point-in-time read of
retained state or output, such as a reaction's `SnapshotReader` or a snapshot
service's reader (`snapshots.maxReaders`). A reader does not subscribe and has
no input progress. Use "reader" only for snapshot reads.

**Service.** A graph component that runs alongside the graph without data
ports (`ComponentRole::Service`).

**State store.** A resource that keeps component state. Its role is
`ResourceRole::StateStore`, its definition section is `stateStores`, and a
component, pipe, admission journal or default selects it with `stateStore`.
The plugins are `drasi-state-store-*` in `components/state-stores/`.
Every store provides `indexedState` and `keyValueState`
(`drasi_contracts::state_services`); only durable stores provide
`persistence`. Query-engine terms such as `IndexBundle` and `create_indexes`
name real indexes, not a resource role.

**Secret store.** A resource that supplies secret values
(`ResourceRole::SecretStore`, `secretStores`, `drasi-secret-store-*`).

**Identity provider.** A resource that supplies identities and credentials
(`ResourceRole::IdentityProvider`, `identityProviders`,
`drasi-identity-provider-*` in `components/identity-providers/`).

**Resource purpose.** What a bound resource is to its user, not its role.
DrasiLib's `ResourcePurpose` has thirteen values; `StateStore` is a store
itself and `State` is state kept in one. Slots such as `indexes`, `storage`
and `processing` keep their names. API names such as `ProviderFactory`,
`ProviderHandle` and `ProviderEntry` cover all three resource roles; in prose
name the specific resource role.

## Positions and progress

**Position.** A location in a source's own change history: a PostgreSQL LSN,
a MySQL binlog file and offset, a SQL Server LSN, a SQLite journal sequence.
A source stamps its change envelopes with positions as opaque bytes
(`SystemMetadata::with_source_position`, read with `source_position()`), and
the graph carries them without interpreting them. A position says where data
came from, not that anyone has processed it. A subscriber commits the
position it has handled as a `SourceCheckpoint` (its `sequence` and
`source_position`), and a source reads its subscribers' committed positions
in `SourceProgressSnapshot::checkpoints`.

**Delivery position.** Where one delivered operation sits in its delivery
stream (`DeliveryPosition`, the `position` of a `DeliveryItem`): the stream,
the batch's sequence, the operation within the batch and the batch's size,
with the producer's epoch for an at-least-once item over a volatile producer
(`epoch()`, version 2) or the output generation of a durable query producer
(`generation()`, version 1). A destination deduplicates by the whole
position or by the operation's `DeliveryItem::id`, never by the stream,
sequence and operation alone: over a volatile producer a new epoch starts a
fresh position, and a newer generation replaces the kept position while an
older one is refused. It is not a source position.

**Progress.** An acknowledged, persisted position: how far a subscriber or a
reaction has durably handled its input. A source reads its subscribers'
progress to resume and to prune history (`SourceProgressSnapshot`). The
Host's `DeliveryRunner` keeps the progress of an exactly-once delivery
reaction; an at-least-once delivery keeps no Host record, and only the
destination's own cursor records what it applied.

**Checkpoint.** A state-store commit point: the processing state of a query
or continuous model committed together with the input position it reflects
(`SourceCheckpoint`, `QueryPublicationCheckpoint`). Recovery resumes from the
last checkpoint.

**Cursor.** A committed position in a producer's output: the producer's
identity, including its epoch, and a committed logical sequence
(`OutputCursor`; `WireCursor` is its form across the plugin interface).
`ReplayProvider::committed_head` returns the current one, and
`replay_after` replays the committed output after one. A snapshot is taken
at a cursor (`OutputSnapshot::cursor`); a follow session continues after its
snapshot's cursor, and a bootstrap session reports the cursor its snapshot
or replay reached (`BootstrapSessionEvent::OutputComplete`). A cursor is not
a pagination token: paged reads continue after a key the caller passes back
(an outbox sequence, a result-row signature, a snapshot name), and transfers
across the plugin interface number their pages (`WireReadPage::index`).

A subscriber does not store an `OutputCursor` itself. To resume from another
component's output it keeps the producer's identity in its bootstrap state
(`BootstrapState`) and the sequence in its committed input progress
(`SourceProgressSnapshot::checkpoints`, keyed by the producer's stream); the
graph rebuilds the cursor from them and asks the producer to replay after it
(`BootstrapRequest::replay_after`). A pipe keeps its subscribers' cursors
itself, durably when its storage is persistent: a `qos` channel keeps each
subscriber's read position in its journal, and a retained pipe its one
subscriber's.

Names that do not follow these definitions: the stored-procedure
reactions' "destination cursor" (`drasi_storedproc_common::cursor`, its
`CursorRow` and `Position`) is delivery progress kept in the destination
database; SQL Server's `drasi_mssql_common::capture::Cursor` is a position;
MySQL's `drasi_mysql_common::capture::connection::Cursor` is a server-side
statement cursor that fetches rows; and the HTTP bootstrap provider's
`cursor` pagination (`PaginationConfig::Cursor`) follows an external API's
next-page token.

## Failures

**Failure kind.** The one failure taxonomy (`drasi_contracts::FailureKind`):
`transient`, `permanent`, `configuration`, `authentication`, `resetRequired`,
`unsupported` and `cancelled`. Lifecycle errors (`LifecycleError`), reaction
delivery failures (`DeliveryFailure`), source failures (`SourceFailure`) and
transport errors are views of it: `drasi_contracts::failure_kind` reads the
first explicit kind in an error chain, else `transient` for a transport
error. `transient` and `cancelled` are the kinds retried on the same owner
(`FailureKind::is_retryable`).

Plugin and in-process failures are classified by different rules, so the
same error can be retried on one path and not on the other. A plugin's error
is classified inside the plugin with `failure_kind`, and the Host restores
the kind as a typed cause: a `LifecycleError` from a lifecycle hook, else a
`ClassifiedError`, or a `DeliveryFailure` for a reaction's classified
delivery. An in-process component's error is classified by the graph's
`operation_failure_disposition`, which reads an explicit `LifecycleError` or
`ClassifiedError` kind and otherwise applies its own rules for graph, pipe,
index, query and I/O errors; it does not call `failure_kind`.
[Failure kinds](reference/errors.md#failure-kinds) lists where the two
differ. A reaction's delivery failure, on either path, is classified by its
`DeliveryFailure` class instead. A panic, an interruption, a closed or broken
plugin activation, or an in-process `LifecycleError` of a kind that is not
retried fails the node. Otherwise a permanent or skipped class applies the
reaction's `onPermanentFailure`, and every other delivery failure is retried
in place: one with a transient class, and one without a class even when it
has an explicit `permanent`, `configuration` or `authentication` kind.

**Reset.** Discarding a component's own retained state because it no longer
matches its source or configuration: a changed source schema, a purged change
position, a changed query configuration, an incomplete bootstrap. A failure
that needs one has the kind `resetRequired`
(`SourceFailure::{SchemaChanged, PositionUnavailable}`,
`QueryRecoveryError::{SourceResetRequired, ConfigurationChanged,
IncompleteBootstrap, IncompleteReset}`); a bootstrap provider reports it as
`BootstrapPreparation::ResetRequired`. A reset is explicit: an operator or
the component's recovery policy authorizes it.

A reset outside an update plan, under a recovery policy's `autoReset` or a
continuous model's `resetConfiguration`, always rebuilds the state from a
fresh bootstrap and is refused without one: a query needs a bootstrap
provider or a connected bootstrap input for `autoReset`, and a plugin
continuous model needs a declared bootstrap provider.

An update plan names its two outcomes (`ComponentUpdateData`). `Rebootstrap`
rebuilds the state from a starting state with a consistent handover; it needs
a factory that rebuilds state
(`ComponentFactory::supports_state_reconstruction`) and a component that
takes a starting state. Any other state change is a `Reset`: the state is
discarded without a snapshot and the component is built as a new one is. A
factory that rebuilds state then reads its input journals again from their
retained start; for any other factory the graph erases the component's own
state but keeps its input positions, output numbering and source progress,
so the component reads on from where it was.

**Recovery.** Resuming retained state after an interruption, without
discarding it: reconstructing the component and completing or rolling back
its interrupted transaction from the last checkpoint. `RecoveryRequired`
errors (`QueryExecutionError`, `OutputBindingError`, `SourceTimeMergeError`)
mean recovery, not reset; the graph performs it when it reconstructs the
instance.
