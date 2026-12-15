# Bootstrap provider standard

This guide states what a bootstrap provider (a `BootstrapFactory` and the
bootstrap providers it creates) must do beyond compiling against the plugin
SDK (`drasi_plugin_abi::ABI_VERSION`). It applies to every crate in this
directory and to the coordinators of the sources they pair with. The SQLite
crates are the reference implementation of a source and the bootstrap provider
paired with it; the HTTP crate is the reference for an unpaired bootstrap
provider.

A bootstrap provider is a graph component, like a source or a reaction: a
definition declares it under `bootstrapProviders`, and its role is
`bootstrapProvider`. Its kind is written
`<publisher>.bootstrap-provider/<name>`, for example
`drasi.bootstrap-provider/postgres-snapshot`, and the SDK refuses a kind whose
role segment is not `bootstrap-provider`. The Host registers each factory as a
`BootstrapProvider` node whose single bootstrap output (`snapshot`) is
connected to a source's bootstrap input, or directly to a continuous model's
bootstrap input. Compatibility between the bootstrap provider and what it is
connected to is declared, never inferred from configuration keys, plugin
identities or a first session. It is checked when a definition is applied and
again when the edge binds.

## Declaration

Every factory implements the required pure
`BootstrapFactory::describe(&configuration)`. It returns the bootstrap
provider's `BootstrapOutputDescription`:

| Fact | Values | Meaning |
|---|---|---|
| `completion` | `quiescent`, `durable` | Quiescent: records only. Preparation is always ready, there are no watermarks, no completion state and no progress binding. Durable: anything else (a source watermark, completion state, a query progress binding, or a non-ready preparation such as `RefreshVolatile`). |
| `pairing` | a `BootstrapProtocol` or none | The coordination protocol the bootstrap provider requires of the source it serves. A paired bootstrap provider is created by that source library's coordinator. |
| `namespace` | `servedSource`, `own` | `servedSource`: records use the namespace (element IDs) and output stream of the source whose bootstrap input the bootstrap provider is connected to. `own`: records carry their own identities. |
| `identity` | an `ElementIdentity` or none | The element identities the bootstrap provider produces, when they must equal the served source's (for example a SQLite file snapshot's tables and keys). |

A bootstrap provider claims no capability: its pairing and the namespace and
identity it serves are relational facts, checked on its edge. The Host computes
its fingerprints from the change marks of its published schema
(`Field::change`, `x-drasi-change`) with
`BootstrapFactoryMetadata::fingerprint_version`: mark `state` (the default)
what decides the starting state readers get (the file, tables, labels, URL and
mapping), and `runtime` what only builds the bootstrap provider again
(credentials, deadlines, bounds, buffering, the transport). Shared connection
options carry the marks of the `*-common` crate that defines them. A secret
never enters a fingerprint.

The Host declares the description unchanged on the node's `snapshot` output,
in its `ComponentDescription`. `BootstrapFactoryMetadata::pairing` repeats the
factory-level pairing (it selects how bootstrap providers are created), and the
SDK refuses a description whose pairing differs, a paired or progress-bound
bootstrap provider that is not durable, a paired bootstrap provider that
does not serve its source's namespace, a completion other than quiescent or
durable, an undeclared namespace, or a factory that declares
`independent_state` (opening a new bootstrap provider is a read of current
state on its own, which initializes nothing) without a quiescent completion.

Sources declare the other side in the relational facts of their own
`Factory::declare`:

- `ComponentDescription::coordination`
  (`BootstrapCoordination { protocol, required, catch_up }`): the protocol the
  source's coordinator implements, whether only a bootstrap provider paired
  through it may be connected (the source admits no live data before its
  coordinated snapshot), and whether those bootstrap providers answer catch-up;
- `ComponentDescription::element_identity`: how the source identifies its
  elements.

The Host owns every bootstrap port and declares its facts: a source's bootstrap
input relays sessions to the bootstrap provider there (`sourceRelay`), and its
bootstrap output completes as that bootstrap provider does (`relayed`). Any
other component's bootstrap input accepts quiescent initialization when its
kind declares `quiescent_bootstrap`, bounded when it declares
`bounded_bootstrap`, and durable otherwise (a Continuous Query, and a
reaction's snapshot inputs); its bootstrap output is an output snapshot
(`outputCut`, namespace `own`). Plugins never declare bootstrap port facts.

## Binding checks

The graph checks each bootstrap edge with `check_bootstrap_edge`, when a
definition is applied and when the edge binds:

1. A paired bootstrap provider requires a source relay whose coordination
   protocol is the bootstrap provider's; a source that requires coordination
   refuses an unpaired bootstrap provider.
2. A bootstrap provider serving its source's namespace requires a served
   source: the source relay it is connected to, or the single source a
   query-local subscriber reads (see Namespace).
3. A bootstrap provider declaring an element identity requires its served
   source to declare the same identity.
4. An input refuses a bootstrap provider whose completion it does not accept:
   a quiescent input accepts only a quiescent one, a bounded input a quiescent
   one or an output cut, and a durable input any. For an input fed by a source
   relay, the relay's completion is the completion of the bootstrap provider
   on the source's own bootstrap input (quiescent with none); the edge from
   the bootstrap provider to the source repeats the check against every
   subscriber the source already serves, so whichever edge binds last finds
   the mismatch.

A mismatch in a definition refuses it at the subscriber's `bootstrap.provider`,
and nothing is stored. At bind, a mismatch never rejects the graph change: both
nodes stay, the edge is failed and unbound, and the subscriber carries a
terminal binding failure (`GraphError::Incompatible` with a `Bootstrap*`
incompatibility) until either side changes. Undeclared facts satisfy no
requirement.

## Pairing

A source and the bootstrap provider paired with it have three parts:

- the protocol constants in the system's `*-common` crate (for example
  `drasi_postgres_common::capture::coordination`);
- the source factory: `HostServices::bootstrap_coordination` declared
  together with `HostServices::source_progress` (the SDK refuses it
  otherwise), `Factory::bootstrap_coordination` returning its
  `SourceBootstrapCoordination::create_bootstrap_coordinator`, and a `declare`
  that declares the offer for every configuration whose coordinator can serve
  a paired bootstrap provider. A setting such as `coordinatedSnapshot: true`
  or `startFrom: snapshot` makes the offer `required`;
- the bootstrap library's factory: usually the SDK's
  `PairedBootstrapFactory::new(kind, protocol)`, which takes no
  configuration and opens the bootstrap provider from the paired source.

The source's coordinator (`PluginSourceBootstrapCoordinator`) constructs the
source and opens each query's bootstrap provider from the same creation
request, so the bootstrap provider uses the source's identity, stream,
connection settings, table selection, keys, slot or barrier names and
retention. Nothing the source owns is repeated in the bootstrap provider's
configuration. The coordinator connects with the source's current activation
credentials (sessions are relayed only while the source is active).
`PluginSourceBootstrapCoordinator::protocol` must equal the protocol the source
declares; the Host refuses the source otherwise. The paired bootstrap provider
receives a typed `SourceBootstrapMetadata` (source, protocol, query, labels
and any catch-up request), never the source's configuration or kind.

The Host creates a coordinator only for a source that declares coordination
and has a bootstrap provider connected to its bootstrap input.

## Catch-up

One coordinator serves every subscriber of its source, each with that
subscriber's own progress. A source whose system keeps history it can read
separately also answers catch-up: the source declares
`BootstrapCoordination::catch_up` in its offer, and the coordinator returns
`true` from `catches_up()` and implements `open_catch_up`. When a persistent
subscriber returns behind its source, the source relay forwards its catch-up
request to the coordinator with the subscriber's saved position (the `after`
argument of `open_catch_up`). The bootstrap provider's `prepare`
returns `ResetRequired` when that history is gone; otherwise its snapshot is
the source's own changes after the position, in the source's order, and its
completion watermark is the position the read reached. Read on a separate
session or lane, so the source's live stream and its other subscribers are not
delayed. The database plugins read a temporary copy of the PostgreSQL slot, a
second MySQL binlog reader, the SQL Server CDC tables or the SQLite journal.

A subscriber that saves its progress can return behind a source that keeps a
progress view of its own. The graph checks when the data edge binds that it
can be caught up, in one of two ways: the source declares `rereads` (it reads
its live stream again, as the SQLite journal source does), or the source
offers catch-up and the subscriber reaches a bootstrap provider paired through
that protocol by the source's `bootstrap` input. Otherwise the data edge is
refused (`CatchUpUnavailable`). That includes a source that declares neither,
and a query that takes the paired bootstrap provider any other way, for
example as its own bootstrap resource.

## Watermarks and completion

A durable bootstrap provider implements every hook of
`DurableBootstrapProvider`:

| Hook | Contract |
|---|---|
| `prepare(state)` | Validate the query's progress and persisted handover state; return `Ready`, `RefreshVolatile` or `ResetRequired`. `state` is the query-owned bootstrap state when the query has one. After a query reset it holds only an unfinished intent: the Host clears a completed handover with the state the reset discards, so a bootstrap provider needs no reset-generation check of its own. |
| `has_pending_snapshot` | Whether a prepared snapshot is needed even after a completed bootstrap. |
| `snapshot(state)` | Persist handover intent before external initialization, then return the record stream and any watermarks known up front. |
| `complete_snapshot` | Boundaries known only after the stream closed (the source watermark the source resumes from). |
| `completion_state` | Final handover state, committed atomically with the watermarks and the completed marker. |
| `recovery_reader` | The query progress reader the bootstrap provider was given, unchanged. |
| `stop` | Finish owned cleanup (see Lifecycle). |

A quiescent bootstrap provider implements `QuiescentBootstrapProvider` (scope
check, `snapshot`, `stop`). The SDK reports it as always ready, never pending,
refuses watermarks it returns and completes it without state, so a quiescent
bootstrap provider cannot hand over by accident. The factory returns the
variant matching its declared completion; the SDK refuses a mismatch.

## Labels

Each query declares the node and relation labels it reads (its query text and
its inputs' labels, without synthetic join relations). The query sends them in
every `BootstrapRequest` (`labels`), a source relay forwards them unchanged,
and the Host passes them to the bootstrap provider in
`BootstrapSession::labels` (paired bootstrap providers receive them through the
coordinator's `open`). A query whose middleware or input pipelines can rename
labels, or that matches a node or relation without a label, sends none, which
means unrestricted. Continuous models send none: their own snapshot is not
bounded by a downstream query's labels.

A bootstrap provider that reads tables selects before it reads: a table is
read only if a requested label can come from it. The HTTP bootstrap provider's
labels come from the templates of each item, so it reads every configured
endpoint and drops the mapped elements whose labels are not requested. A
configured selection (`tables`, `labels`, `nodeLabels`) is an upper
bound: a requested label outside it yields no data. An empty request is a real
restriction (nothing of that kind), while no request selects everything
configured.

## Namespace

A bootstrap provider serving a source's namespace never configures the source:
the graph relation supplies it (`served_source` in drasi-lib). Connected to a
source's bootstrap input, the bootstrap provider serves that source and its
single output stream; connected directly to a continuous model's bootstrap
input, it serves the single source that subscriber reads (the producer of its
data inputs). The Host passes the result in `BootstrapSession::served`;
`BootstrapSession::served()` fails if it is missing. A subscriber that reads no
single source gives the bootstrap provider no namespace, and the edge is
refused when it binds (`BootstrapNamespace`); a declared element identity is
compared with the served source's in either case.

## Configuration

- Keys are lowerCamelCase at every level and every nested type has
  `deny_unknown_fields`. `describe` parses the whole typed configuration, so
  a misspelled nested key is refused when the graph asks for the description,
  before any I/O. The database bootstrap providers take one flat object. The
  HTTP bootstrap provider keeps its endpoints under a typed `settings`
  object.
- A bootstrap provider that accepts its source's settings publishes the
  source's own options from the shared `*-common` `definition` module (SQL
  Server, MySQL, PostgreSQL), less the options only the source uses, plus its
  own fields with the defaults it publishes. Never write a second definition
  of a shared option: its type, default, description and change mark come
  from the shared module.
- Mark each secret setting itself (`password`, or an endpoint's `token`),
  never a whole object such as `settings`. The database bootstrap providers'
  secrets are top-level fields.

## Lifecycle

- Construction is configuration-only: no I/O, nothing whose result depends on
  the time, no secret resolution beyond validation.
- `stop` is required. It finishes owned asynchronous cleanup (workers, cursors,
  connections), retains unfinished work on error and returns success only when
  nothing the bootstrap provider owns is still running. A bootstrap provider
  whose stream owns all of its resources documents why `stop` has nothing to
  do.
- A bootstrap provider that reads its source outside its operations owns that
  work: one run at a time, each with its own cancellation, which the snapshot
  stream cancels when it is dropped, and joins that wait gracefully and retain
  the worker after a timeout. `SnapshotWorker`
  (`drasi_plugin_sdk::contracts::runtime::workers`) does this, and the HTTP,
  PostgreSQL, MySQL and SQLite file snapshots use it. Cleanup that retries
  against an external system waits on `SnapshotWorker::cleanup_retries`, which
  every cancel notifies, so a later stop starts the attempt in flight again.
- A bootstrap provider owns no graph state to erase. State that outlives a
  session (a replication slot, a barrier marker) belongs to the paired source,
  which erases it on its own erasing disposal; this is why such state must be
  named from the source's identity, never from bootstrap provider
  configuration.
- Each session gets its own bootstrap provider for the requesting query.
  Cancelling a stream requests cancellation; the Host awaits `stop` before
  reuse, query stop or deprovisioning.

## Tests

Each bootstrap provider crate must cover:

- the change class of each setting
  (`drasi_plugin_sdk::testing::assert_bootstrap_changes`);
- `describe` and `metadata` agree (`BootstrapFactoryMetadata::validate_description`),
  and configuration keys the graph relation or the paired source own are
  refused;
- published keys are camelCase (`config::ensure_camel_case`),
  published defaults equal the parsed defaults, and an unknown nested key is
  refused;
- the bootstrap provider variant matches the declared completion;
- the served source is required from the session for `servedSource`
  bootstrap providers;
- label selection within the configured upper bound;
- for a paired source and bootstrap provider, the source's coordination offer
  for each mode (in the source crate) and the coordinator's bootstrap provider
  (the container suites of the source crates and the Host SDK).

Graph-level binding checks are covered in
`lib/tests/recovery/bootstrap_binding.rs` and the contract tests in
`contracts` (`src/component/description/tests.rs`).
