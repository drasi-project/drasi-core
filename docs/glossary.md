# Glossary

The words Drasi uses for its components and their roles. Code, plugin kinds,
packaging, metrics and documentation use these words and no synonyms.

## Components

**Source.** A component that brings changes into the graph from an external
system (a database's change feed, an HTTP endpoint, an OpenTelemetry
collector). Its role is `ComponentRole::Source`; its plugins are
`drasi-source-*` crates in `components/sources/`.

**Bootstrap provider.** A component that serves the initial data (a snapshot)
a subscriber needs before it can apply live changes. It has no data ports; it
answers addressed bootstrap requests per session. Its role is
`ComponentRole::BootstrapProvider`; its plugins are `drasi-bootstrap-*` crates
in `components/bootstrap/`. Not "bootstrapper" or "initial-data provider".

**Continuous Model.** A component that keeps its state up to date from the
changes on its inputs and writes changes on its outputs when that state
changes (`ComponentRole::ContinuousModel`, role string `continuousModel`). A
graph definition lists them under `continuousModels`; their plugins are
`drasi-continuous-*` crates in `components/continuous-models/`. Write "a
continuous model" in running text and "Continuous Model" in titles and when
naming the concept. Not "transformer".

**Derived names.** A specific kind of continuous model takes a derived name:
**Continuous Query** (`drasi.query/indexed`), **Continuous Policy**
(`drasi.standard/policy`), **Continuous Optimizer**
(`drasi.standard/optimization`), **Continuous View** (`drasi.standard/view`),
**Continuous Arithmetic** (`drasi.standard/arithmetic`), **Continuous
Geometry** (`drasi.standard/geometry`) and **Continuous Middleware**
(`drasi.standard/middleware`, `drasi.standard/stateful-middleware`). Text about
one kind uses its derived name, or the short form ("query", "policy"); only
text about the role in general says "continuous model". The built-in models
(`drasi.lib/transaction`, `drasi.lib/middleware`, source time merge) are named
by what they do: the transaction model, the middleware model, the source time
merge model.

**Continuous Query.** A continuous model that evaluates a Cypher or GQL query
and emits result changes. It executes as `ComponentRole::ContinuousModel` and
declares `ComponentSemanticKind::ContinuousQuery`. "Query" alone means a
Continuous Query. DrasiLib manages it through the same continuous-model API as
every other kind (`add_continuous_model` with a `QueryConfig`).

**Reaction.** A component that delivers its inputs to something outside the
graph (an HTTP endpoint, a database procedure, a log) and has no outputs. Its
role is `ComponentRole::Reaction`; its plugins are `drasi-reaction-*` crates in
`components/reactions/`, and their kinds carry a role suffix only as the
[identifier grammar](identifiers.md#factory-kinds) says
(`drasi.network/http-reaction`). Not "sink".

**Delivery reaction.** A reaction whose deliveries the Host records and
completes for it: it declares `HostServices::delivery_reaction`
(`DeliveryReactionMode::External` or `Transactional`), and the Host's
`DeliveryRunner` hands it one operation at a time and keeps its delivery
progress. Examples: `drasi.network/http-delivery`,
`drasi.network/grpc-delivery`.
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

**Component kind.** The one public category DrasiLib reports in events, logs,
inspection and its graph view: `ComponentSemanticKind` (`source`,
`continuousModel`, `continuousQuery`, `reaction`, `service`,
`bootstrapProvider`). It is the descriptor's declared kind, otherwise its
execution role's. Not to be confused with a **factory
kind**, the implementation identifier `drasi.<family>/<name>`
([identifier grammar](identifiers.md)).

## Positions and progress

**Position.** A location in a source's own change history: a PostgreSQL LSN,
a MySQL binlog file and offset, a SQL Server LSN, a SQLite journal sequence.
A source stamps its outputs with positions (`DeliveryPosition` on a
delivery). A position says where data came from, not that anyone has
processed it.

**Progress.** An acknowledged, persisted position: how far a subscriber or a
reaction has durably handled its input. A source reads its subscribers'
progress to resume and to prune history (`SourceProgressSnapshot`); a
delivery reaction's progress is kept by the Host's `DeliveryRunner`.

**Checkpoint.** An index-store commit point: the processing state of a query
or continuous model committed together with the input position it reflects
(`SourceCheckpoint`, `QueryPublicationCheckpoint`). Recovery resumes from the
last checkpoint.

**Cursor.** A read-pagination token for reading a bounded output or snapshot
in pages (`OutputCursor`, `WireCursor`). A cursor is not stored as progress.

Names that do not yet follow these definitions: the stored-procedure
reactions' "destination cursor" (`drasi_storedproc_common::cursor`, its
`CursorRow` and `Position`) is delivery progress kept in the destination
database;
MySQL's `drasi_mysql_common::capture::connection::Cursor` and SQL Server's
`drasi_mssql_common::capture::cursor::Cursor` are positions.

## Failures

**Failure kind.** The one failure taxonomy (`drasi_contracts::FailureKind`):
`transient`, `permanent`, `configuration`, `authentication`, `resetRequired`,
`unsupported` and `cancelled`. Lifecycle errors (`LifecycleError`), reaction
delivery failures (`DeliveryFailure`), source failures (`SourceFailure`) and
transport errors are views of it. A plugin failure carries its kind across the
plugin interface, and the Host restores it as a typed cause
(`ClassifiedError`), so `drasi_contracts::failure_kind` classifies plugin and
in-process failures alike. Only `transient` and `cancelled` are retried on the
same owner.

**Reset.** Discarding retained state and rebuilding it from a new bootstrap,
because the state no longer matches its source or configuration: a changed
source schema, a purged change position, a changed query configuration, an
incomplete bootstrap. A failure that needs one has the kind `resetRequired`
(`SourceFailure::{SchemaChanged, PositionUnavailable}`,
`QueryRecoveryError::{SourceResetRequired, ConfigurationChanged,
IncompleteBootstrap, IncompleteReset}`); a bootstrap provider reports it as
`BootstrapPreparation::ResetRequired`. A reset is explicit: an operator or
the component's recovery policy authorizes it.

**Recovery.** Resuming retained state after an interruption, without
discarding it: reconstructing the component and completing or rolling back
its interrupted transaction from the last checkpoint. `RecoveryRequired`
errors (`QueryExecutionError`, `OutputBindingError`, `SourceTimeMergeError`)
mean recovery, not reset; the graph performs it when it reconstructs the
instance.
