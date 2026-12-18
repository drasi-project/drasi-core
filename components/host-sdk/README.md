# Drasi Host SDK

## Shared telemetry

A plugin library exports every table of the plugin ABI 0.1.0 table set, including its telemetry table, and the loader refuses a library that lacks one. Factories bind the actual graph-owned telemetry before
calling constructors, including service-aware construction. Opaque metric tokens
are scoped to the binding and generation; updates call the host recorder directly
and never enter the droppable span queue. Log records use the selected
component-log destination once.

Configure collection through the [telemetry settings reference](../../docs/reference/telemetry.md#profiles-and-settings).
Deferred graph resource construction also supplies an owned resource scope.
Direct constructor/provider callers outside graph construction must enter an
explicit `ExecutionScope::with_plugin_telemetry` binding. No factory guesses a
global instance identity. V1/base-only plugins retain supported host observations
while missing internal telemetry is reported; required metric support
fails before construction. A malformed advertised V2 extension is rejected.

`PluginSpanCollector` owns bounded collection, not the graph or exporter.
Stop producers, retain their callbacks through cleanup, drain the collector,
then shut down the provider. Cancelling a public wait does not discard the
owned worker. Recorders and sampling callbacks must perform no network I/O or
recursive telemetry updates.

Rebuild actual libraries after SDK changes. `make test-plugin-telemetry` runs
real telemetry/context/logging checks and a no-OTel metrics/log profile.

## Component lifecycle and managed updates

The host binds runtime services before calling `initialize` once for each
constructed object. That object may then go through repeated `start`/`stop`
cycles before final `dispose`. A replacement object has a new lifetime even
when its logical component UUID is retained. Failed initialization still needs
disposal; interrupted cleanup remains owned until it actually finishes.
`pause` and `resume` are temporary processing boundaries, not destruction.
Deleting owned resources is separate and explicit (`dispose` with
`StateIntent::Erase`): neither a stop nor a preserving disposal deletes
persisted data.

Managed updates require a registered factory recipe whose author implements
update planning. The host asks that factory whether to retain the object,
restart it, reconstruct it, or reject the change, and whether state can be
preserved or must be rebuilt from a bootstrap. A plan is not permission to
discard unconfirmed output, shared history, or another subscriber's data. The
configuration owner records the accepted operation identity before execution
and confirms completion before processing resumes. Configuration durability
does not itself provide durable processing state.

**Current Core limitation:** every managed `Rebootstrap` plan is rejected,
including when a bootstrap provider is available. Initial bootstrap is
unaffected. Snapshot/live handover, exact queued-work treatment and downstream
reset acknowledgement still need a graph-owned protocol; see
[CW-92](../../lib/docs/computation-graph-remaining-work.md#cw-92).

Externally supplied objects without an update-capable recipe use explicit graph
changes and remove/add instead. Their normal stop/disposal hooks still run.
Plugin ABI **0.1.0** carries factory plans and
retained-object updates; earlier plugin ABI layouts are rejected. The generic
adapter rejects update assessment requiring unresolved configuration
references or construction-time input bindings rather than inventing values.
Plugin libraries remain process-pinned: reconstructing a component is not
hot-swapping its library.

See the [plugin SDK guide](../plugin-sdk/README.md) for plugin hooks,
capability declarations, and update request types.

<a id="provider-plugins-secret-stores-identity-providers-and-index-providers"></a>

## Resource plugins: secret stores, identity providers and state stores

Next to component and bootstrap factories, a plugin can publish
**provider factories** (`PluginDefinition::with_providers`). Each has an
`ImplementationIdentity` (its kind, such as `drasi.secret-store/file`), a
`ResourceRole` (`secretStore`, `identityProvider` or `stateStore`), a configuration version and
a described configuration schema. The loader reads secret-store and identity
factories from the `drasi_plugin_providers` extension, for a
loaded library and for `PluginLibrary::from_definition` alike. State stores
are in-process only: `from_definition` links them directly and a loaded
library cannot publish them.

`PluginRegistry::register_plugin` registers providers atomically
and refuses a provider identity another plugin already publishes; it lists
them as `PluginKindEntry`s with `role` set to `SecretStore`, `IdentityProvider` or
`StateStore`. `provider_registry()` returns the `plugins::ProviderRegistry`
(lookup by resource role, kind and optional version; several versions of one kind
require a version), `provider_metadata()` their declarations and
`provider_configuration_schema` the JSON Schema for discovery.

`plugins::ProviderFactoryProxy::create` constructs and opens a provider;
`ProviderProxy` bounds every request by its resource role, limits concurrency to
the factory's declaration (BUSY beyond it), applies a 30-second deadline and
closes once (`ResourceCleanup`). Provider messages are logged only at debug
level on target `drasi::providers`; Host errors name the resource, the secret
or provider and a reason (`notFound`, `denied`, `invalid`, `unavailable`),
never a value. Only `unavailable` is retryable.

### Resource entries

DrasiLib stores each resource's settings as a typed
`drasi_contracts::resources::ResourceEntry`, tagged by `kind` (re-exported as
`drasi_lib::graph::ResourceEntry`). `management::HostManagementResources`
resolves the shared kinds and refuses any other kind by name with
`drasi_lib::management::UnsupportedResourceEntry`: a `custom` kind it does not
know, and the kinds DrasiLib resolves itself (`inspection`,
`configurationJournal`, `scheduling`).

Three resource entries name their implementation as a host instance or as a factory
the graph constructs:

```json
{"kind":"secretStore","provider":"secrets"}
{"kind":"secretStore","provider":{"kind":"drasi.secret-store/file","configurationVersion":1,
  "configuration":{"path":{"Reference":{"resource":"env","key":"env:SECRETS_FILE","secret":false}}}}}
{"kind":"identityProvider","provider":"database-identity","context":{"scope":"https://database.windows.net/.default"}}
{"kind":"stateStore","provider":{"kind":"drasi.state-store/rocksdb","configurationVersion":1,
  "configuration":{"path":{"Literal":"query"}}}}
```

- The factory form needs a graph-owned declaration; the provider is created
  for the resource and closed with it. A host instance is shared and stays
  open. Provider configuration uses `ConfigurationValue`'s serialized form and
  may reference the graph's resources; references are resolved once, when the
  provider is constructed.
- `secretStore` resources are `ConfigurationResolverResource`s resolving
  `secret:NAME` and `secret-json:NAME`; the Host caches nothing. An instance can
  have any number of named stores. A store's own configuration may reference
  only the environment (`env:`/`env-json:`), so stores never depend on stores.
- `identityProvider` resources are `plugins::IdentityResource`s. The entry's
  fixed `context` overrides properties components supply. A provider lives as
  long as its resource; rotating its own secrets takes an entry change
  (recreate) or a provider that re-reads its source.
- `stateStore` resources take a factory form or a host instance; only the instance
  form accepts the `implementation`/`configurationVersion` pins. Factory-form
  stores are protected recovery domains unless the kind's lists never
  provide `persistence`. `with_storage_root(root)` gives file-backed stores
  `root/<instance name>` for host instances and
  `root/<instance>/<graph>/<resource>` for graph-owned ones. A `temporary`
  store is built in the location DrasiLib fills from its temporary directory.
- Every binding of a resource carries what it provides (its
  claims): a secret store `secrets`, an identity provider `identity` (its
  kind's `provides`, or the resource role's for an application object), and a
  state store `indexedState` and `keyValueState`, plus `persistence` exactly
  when its declared durability guarantees that
  committed data survives a process restart; a `temporary` store provides
  both storage services but no `persistence`.
- Changing a `secretStore` or `identityProvider` entry recreates the resource and
  keeps its users' state (`plan_update`).

`HostManagementResources::with_provider_instance(name, ProviderSelector)`
constructs a named host instance eagerly. Instance configuration may
reference the reserved `environment` resolver and, except for secret stores,
secret stores registered earlier by name.
`with_application_provider(name, ApplicationProvider)` registers an object the
program built itself (state store, secret store or identity provider) under
a name; an entry whose provider names it resolves to that object, which the
program keeps owning. `with_state_store` and
`with_versioned_state_store` register state stores the same way.

Entries built over a component's store take that store as their single
`ResourcePurpose::StateStore` dependency: `{"kind":"processing","publication":"atomic"}` is a
stateful plugin's `PluginProcessingResource` (`processing` slot,
`ResourcePurpose::State`). `memoryStateStore`
takes `enableArchive` (keep element history for past-value functions). A `qos`
entry's `channel` restates the QoS channel definition plus `maxEntryBytes`, the
journal entry limit (default 64 MiB).

`ResourceRole` describes the three resource roles; `ResourcePurpose`
describes how any bound resource is used (thirteen values, including
`StateStore` for the store and `State` for state kept in it). Deliberate
`ProviderFactory`, `ProviderEntry`, `ProviderHandle` and `ProviderRegistry`
API names, the `provider` selector field and the ABI `providers` extension
are unchanged. Definitions declare `stateStores` and select them with
`stateStore`; resource IDs use `state-store/<name>`, `secret-store/<name>`
and `identity-provider/<name>`.

Every current state store provides `indexedState` and `keyValueState`.
The Host adds the storage service it uses to each kind's lists and bound-slot
declaration: `indexedState` for `processing`; `keyValueState` for `state`,
`source_progress`, `input_progress` and `delivery`. Delivery additionally
requires `persistence`. Admission binds a journal whose store DrasiLib
checks instead. A temporary store keeps both services, losing only
`persistence`. See the [complete M1.h mapping](../../docs/reference/capabilities.md#state-store-services-and-slot-requirements).

A caller building a handle by hand must include the store's claims:

```rust,ignore
let resource = ResourceHandle::new(
    ResourcePurpose::State,
    Arc::new(PluginProcessingResource::new(provider.clone())),
)
.with_claims(drasi_lib::graph::state_store_claims(provider.as_ref()));
```

`QueryStateStoreResource::handle` already supplies these claims.

The `configuration` entry has no settings and resolves environment values
only, so stored state never holds a secret value. Reference a `secretStore`
resource for secrets. `HostConfigurationResolver::with_secret` remains for a
resolver a program binds directly.

## Identity and credentials

Factories declaring `HostServices::activation_credentials` or
`HostServices::credentials` accept an optional `identity` dependency of
concrete type `plugins::IdentityResource`, for sources, continuous models,
reactions and subscribers alike. Static callers can also use
`PluginComponentFactory::create_component_with_services` with
`PluginServices { identity: Some(resource), .. }`.
No provider object crosses the boundary; in-process providers are
statically linked plugins.

- **Pushed at activation**: a START (and an erasing DISPOSE) carries
  credentials for the component's configured hostname and port, plus the
  resource's fixed context. Username/password, token (optional expiry) and
  certificate credentials are delivered; a component without certificate
  support fails START with a clear, value-free error.
- **On demand**: a factory declaring `credentials` receives a
  `CredentialService` and requests credentials with a bounded context (at most
  32 properties) from START until STOP completes, and during an erasing
  DISPOSE; otherwise requests fail CLOSED. At most four requests are in flight
  per component (BUSY beyond that), each with the provider deadline. The Host
  caches nothing, so every request refreshes; providers own token caches.

A coordinated source passes its own Identity dependency to the coordinator it
creates; the live source still receives credentials through its normal START.
Unpaired bootstrap providers receive no identity.

## Delivery-reaction completion

Delivery-reaction factories use the Host's existing `DeliveryRunner`, not a
plugin-owned progress store. Programmatic construction uses
`PluginComponentFactory::create_delivery_reaction`; graph factory specifications require exactly
one `delivery` dependency, a `ResourcePurpose::StateStore` resource whose handle contains
`DeliveryReactionResource { provider, options }`. Scope comes from the graph.
External completion and transactional state/completion are distinct persisted
modes; neither upgrades acceptance-only reactions or promises external exactly-once
effects. Ordinary factories require no delivery resource and acquire no ledger.
See the [delivery-reaction contract](../plugin-sdk/README.md#optional-host-owned-delivery-reaction-completion)
for lifecycle, storage, retry and handler restrictions.

Managed construction uses a graph-owned state entry:
`{"kind":"deliveryReaction","maxStreams":16,"receiptsPerStream":64}`; its
ledger survives a process restart. Its `resource_dependencies` must name exactly one actual
state-store resource. The runner makes one attempt per delivery; a failed
operation keeps the completed prefix and the graph retries the input in place
under the reaction delivery-failure model. The entry reuses the
declared provider while isolating delivery storage by instance and graph. It
cannot substitute a producer's shared transaction group for the reaction's
own per-operation transaction. Component specifications bind this resource
under `delivery`. Actual constructed storage must meet the requested guarantee.

## Handled input progress and position policy

Standalone continuous models and ordinary **Handled** reactions may
additionally bind an optional `input_progress` dependency. It is a `Checkpoint`
resource containing `QuerySourceProgressResource` for that exact graph/component.
The Host attaches `ComponentRecovery::with_volatile_input_progress`; the graph,
not the proxy or plugin, publishes completed input after handling and output
completion. The owner remains volatile (`persistent=false`) and implies neither
restart durability nor a remote transaction. Accepted reactions, sources, services,
transaction participants and delivery-reaction wrapper factories cannot opt into this
tracker. A continuous model factory may also support transaction participation; that
capability does not prevent tracking its separately constructed standalone
instances. An instance with this tracker cannot be converted into a transaction
participant. Omitting it preserves the ordinary fast path.

`PluginComponentFactory::create_component_with_services` with
`PluginServices { input_progress: Some(input_owner), .. }` provides programmatic
construction. `input_progress` never reaches the plugin.

A producer's optional immutable cursor comparator (the `position_policy`
table) is read once at construction and attached to its recovery contract
with `with_subscriber_positions`. DrasiLib binds it into each subscriber's input
progress when that subscriber's edge is installed, and uses it to drop repeated
positions on volatile edges. It interprets bounded source positions, not a
generic minimum scalar, and can run while source or continuous model processing is
pending. Its opaque handle remains producer-owned; no Rust comparator or storage
pointer crosses the ABI.

A query binds its own `sourceProgress` resource to `source_progress`; an
eligible continuous model or handled reaction binds it to `input_progress`. Matching names
alone do not establish ownership. A source never binds a subscriber's progress:
for any factory that declares `source_progress`, the Host creates the source's
own port view (`QuerySourceProgress::port_view`), which the graph keeps from
the progress its subscribers save (the oldest saved position of the running
ones, and reserved change numbers). The source's optional `source_progress`
binding names a state-store resource (`QueryStateStoreResource`) that keeps
the view across a crash; without one, the view lasts for the process.

Handled-branch latency uses the telemetry table's timing callback. The Host retains
graph-local timing resolvers, not an origin's clock or an idle completed origin.
Imported input and reply carriers acquire bounded host leases. Producer-owned
reply buffers retain their leases until host import or buffer release; callback
contexts outlive outstanding owners. Component telemetry lifetimes fence
replacement/retirement, while release remains available for cleanup.

Ordinary operations use V3 only after an enabled timing origin binds a
resolver. Disabled timing performs no timing callback or context-copy allocation.
V1/V2-only propagation is an explicit coverage gap, not a loader downgrade or a
business-processing failure. Host-observed terminal `Handled` calls remain
measurable with retained input provenance. Existing delivery-reaction wrapper callbacks
continue through their frozen negotiated interface, without pretending to
transport V3 ownership or changing their completion/durability semantics.

Build the actual SDK fixture before qualification:
`make build-telemetry-fixtures`; the
`plugin_handled_branch_latency` test then exercises a continuous model retaining
input across a continuation and the final source-to-reaction histogram without OTel.

Secret-bearing configuration uses canonical component specifications with
`ConfigurationValue` references to declared configuration resources. Server's
readable graph `config` object contains literal values; embedding a reference-like
object there does not turn it into a reference or bypass secret validation.

`PluginComponentFactory::specification` and `specification_from_config` take the
stored configuration (`ConfigurationValue`): literals, and references at any depth.
A literal configuration is validated against the plugin's schema as a whole; in
one with references, a reference is accepted wherever the schema allows a value
(the graph's validation applies the secret rule) and each key is stored as given,
never resolved. A reference in the setting the ports derive from, the `ports`
format selection, is refused, naming the field.

## Source data inspection

The Host reads the `source_schema` table and exposes its
actual `SourceSchemaReader` through the component's read capability. Schema reads
do not occupy `next()`'s operation slot and cannot retain a removed component
through an inspection handle. The SDK fences activation changes and the Host
fences proxy retirement; neither substitutes configuration metadata or an empty
schema for a failed read.
No application SQL read/write API is added to DrasiLib or the plugin ABI.

## Output snapshot, replay and follow

The Host uses the `output_reads` and `output_follow` tables only for factories
that declare `output_snapshots`, `output_replays` or `output_follows`, and opens
exactly the declared providers at construction. `PluginComponentProxy` exposes
them through `Component::output_readers()` as real shared
`SnapshotProvider`, `ReplayProvider` and `SnapshotFollowProvider` objects; no
executor, row store or graph is created. Reads never use the component's data
operation slot. Snapshots and replays arrive through the extension's paged
transfers, each page bounded, so a large observation is read page by page. The
proxy's fence ends reads and closes follow leases on stop, restart and release,
whatever the library does, and decoded snapshots, replays and live items are
validated (schema, owner, full images, logical progress, complete tail, item
order) before they are returned; malformed or oversized buffers are `Invalid` or
explicit limit errors. A lease's follow acknowledges only items it
actually returned. Providers hold only their own library's handles, released once
when the last provider reference is dropped.

## Port format selection

When a plugin factory opts in (it declares `Capabilities::port_formats` or an
optional object `ports` configuration field), `PluginComponentFactory`
resolves the literal `ports` configuration against the plugin's own declared
schemas and nothing else. `specification`/`specification_from_config` describe the
selected ports before construction; `validate` and the graph's definition check
reject a specification whose ports differ from the resolution, and an unknown
port or format, before `create`. The factory's `port_formats()` exposes the
catalogue; instances are built with the resolved ports and the Host re-checks the
constructed component's descriptor. No format is converted or defaulted. See the
plugin SDK's "Optional per-port format selection".

## Bootstrap provider nodes

Each loaded bootstrap factory is registered as a graph component factory,
`PluginBootstrapNodeFactory`, with the `BootstrapProvider` role. A provider node
has one `snapshot` bootstrap output and no live ports. Connect it to a source's
`bootstrap` input, or directly to a query's or continuous model's `bootstrap` input
as a local provider. `PluginRegistry` exposes `bootstrap_factories()`
and `bootstrap_metadata()` from the already loaded libraries.

A provider node serves one provider instance per bootstrap session, created for
the subscriber named in the session request. Its specification carries the
factory's `configurationVersion` and `configuration`; configuration references
declare their `SecretStore` dependencies and remain references in persisted
definitions. Optional dependencies:

| Slot | Role | Use |
|---|---|---|
| `source_progress` | `Checkpoint` | One or more query progress owners. A session uses the owner whose query matches the request's origin subscriber; durable factories require it. |

A source-paired factory takes no extra slot: it must be connected to the
`bootstrap` input of a coordination-capable source and uses that
source's coordinator and the requesting subscriber's progress. Construction rejects a paired
provider whose configured `source` is not the connected source or whose
configured `stream` is not one the connected source publishes.

A provider node accepts bootstrap requests that arrive before it starts and
serves them once it is running; requests fail only after it is disposed.

A durable session forwards the subscriber's persisted bootstrap state to the
provider and returns the provider's state markers to the subscriber. A subscriber
with completed progress does not bootstrap again after restart. Stopping the
node stops in-flight sessions and awaits provider cleanup.

Sources relay bootstrap sessions from their connected provider to the
requesting subscriber and add the source's handover boundary. Every session,
including one for a subscriber added later, gets its own snapshot and
boundary; the subscriber skips live changes its snapshot covers. Only a
source's very first start, when its port view has no saved position or
completed bootstrap, holds the live stream until the first boundary; START then
carries `fresh_start: true` (`StartContext::fresh_start()`). Restarts and late
subscribers never pause the live stream.

Continuous models that declare `quiescent_bootstrap` or `durable_bootstrap`
bootstrap over their `bootstrap` input edges when any are connected.
Continuous models that publish output snapshots (such as the Continuous
Query) expose a `snapshot` bootstrap output served from their committed output
snapshot, so downstream queries and continuous models bootstrap from them over an
edge.

## Source bootstrap coordination

Sources declaring bootstrap coordination may share their actual engine
with a separately loaded paired bootstrap factory. This is not a SQL or general
service API, and there is no coordinator resource or recipe to declare. The
source coordinates: when a provider is connected to its `bootstrap` input, the
source creates its library's coordinator (`PluginSourceBootstrapResource`) from
its own port view and registers it for its
instance, graph and component. Registrations are scoped to the running graph, so
parallel runtimes that reuse instance and component IDs never share a
coordinator. A paired provider node finds the coordinator of the source its
`snapshot` output is connected to in its own graph, and serves each session with
the actual progress owner of the requesting subscriber, as the graph found it on
the source's edges. The host passes that owner to the coordinator when it opens
the session (the coordinator's `open` takes the subscriber's
`SourceProgress`), so one coordinator serves every subscriber of its source.
A subscriber the view knows must use its actual progress; a provider driven
outside a graph uses its query's own same-graph progress.

A returning persistent subscriber's catch-up request reaches the same
coordinator. When the source's description offers catch-up
(`BootstrapCoordination::catch_up`), the Host opens the provider with the
coordinator's `open_catch_up` and the subscriber's saved position, and the
provider replays the source's changes after it on that subscriber's bootstrap
edge, without delaying the source or its other subscribers. A source that
re-reads its live stream instead declares the `reread_check` capability; the
Host binds its `SourceRereadCheck` to the source's bootstrap relay, which asks
it, through the `REREAD_CHECK` operation, whether the subscriber's position can
still be re-read. A subscriber whose history is gone resets or fails on its
own, as its recovery policy says. A persistent subscriber that can use neither
way, for example a query given the paired provider as its own bootstrap
resource instead of reaching it through its source, is refused when its edge
binds (`CatchUpUnavailable`).

```text
paired provider.snapshot -> source.bootstrap
source.out               -> query.in
source.snapshot          -> query.bootstrap
```

Pairing requires Arc identity, not matching IDs, paths, configuration, or an
equal reconstructed owner. The coordinator-owned read capability activates when the coordinator is created, without snapshot,
subscription, or network I/O. The source still receives its separate normal
live binding, activated by source lifecycle. Cleanup retains an accepted STOP
operation and readers across cancelled/timed-out awaits and failed cleanup.
Successful final cleanup revokes every reader. Paired query providers retain
the real query recovery reader and use the existing bounded bootstrap
operations and retirement behavior. Standalone file bootstrap and ordinary
source construction are unchanged.

A successfully stopped paired provider may be replaced even while its old handle
is retained. The old lease cannot resume, cancel, or stop the replacement. Active
providers and incomplete, cancelled, or failed cleanup remain fenced until the
actual cleanup operation succeeds; dropping their handles does not erase that
obligation. A rejected replacement open, reader, or scope leaves the stopped
original usable. Dropping a never-started source permits reconstruction, but
dropping after failed or cancelled START/STOP does not bypass cleanup.
Retained subscriptions remain usable through
failed or cancelled coordinator cleanup and are revoked only at final retirement.

Programmatic assembly outside a graph may still use
`PluginComponentFactory::create_source_bootstrap(...)`,
`create_component_with_services(...)` with `PluginServices::source_bootstrap(...)`, and
`PluginBootstrapFactory::create_paired_subscriber_provider(...)` with
a `PluginSourceBootstrapProgress::Single` owner.

The focused Host coordination tests cover the single-owner progress mode, both Tokio runtime
flavors, real malformed/partial library discovery, constructor callback counters,
exactly-once release of transferred owners, actual owner identity,
retained-provider replacement, dropped cleanup obligations, and subscription retirement.
Build the discovery fixtures before running this suite:

```sh
cargo build -p drasi-host-sdk --example bootstrap_coordination_metadata_fixture \
  --example bootstrap_coordination_partial_fixture
cargo test -p drasi-host-sdk --lib bootstrap_coordination
```

## Integrated desired-state management

Managed graphs support shared QoS channels as well as component factories.
`HostManagementResources::with_state_store` registers external processing
storage for `qos` entries. Factories expose their executable record
schemas so persistent channels use the same validators when replaying data.
See [pipe QoS](../../docs/reference/pipe-qos.md) for profiles, subscription
retirement and the difference between durable acceptance and completed effects.

QoS entries optionally select `recovery` through the shared
`drasi_contracts::resources::QosRecovery` (re-exported as
`management::QosRecoveryConfig`). `kind: admission` names the actual source
`component`, `maxProducers` and `receiptsPerProducer`; `kind: replay`
selects `receiptCapacity` for retained producer output. The host supplies the
actual instance/graph identity, not configuration-provided identity claims.
Both modes require a durable, backpressured channel and evidence that its
storage survives a process restart. They cannot be combined. Omission is explicitly disabled: reopening
a tracked journal without the matching mode fails rather than silently
disabling or restoring an unrequested service. Plain volatile entries retain
their ordinary path without receipt machinery.

Shared transactions use `{"kind":"sharedStorage","provider":"disk","component":"query"}`
for the producer's graph-owned `ResourcePurpose::StateStore`, and `{"kind":"sharedQos",
"channel":{...},"recovery":{"kind":"replay","receiptCapacity":64}}` for each graph-owned journal. The latter has exactly one
`StateStore` entry in `DesiredTopology.resource_dependencies`. The graph passes
the actual group handle into its constructor and releases journals before storage.
Its pipe also names the group in `shared_storage`. Same-named independent providers
cannot substitute for that group. The resolver protects persistent recovery
domains before acceptance, including when their live resources are unavailable.
Shared domains can change after successful instance stop and a graph-held proof
that producer output, required journal cursors and scheduled work have drained.
Storage gates and restart protection remain held through durable acceptance.
Initialized standalone query/transaction owners, persistent QoS journals and
subscribers also support verified drain. Subscribers use completed-ledger
evidence only after successful storage cleanup; bootstrap providers hold their
own stopped lifecycle. Unsupported owners and unresolved obligations still
reject ordinary changes. Explicit revision-bound loss authorization only permits
complete domain removal, never data deletion, in-place reset or migration; see
[managed retirement](../../docs/reference/managed-configuration.md#explicit-loss-authorized-removal).
Resolver wrappers
must forward `validate_transition` and `resolve_with_dependencies`.

Load and verify libraries with the existing loader/lifecycle APIs, register
them in `PluginRegistry`, and supply `factory_registry()` to
`DrasiLib::builder().with_component_factories(...)`. The registry includes
standard graph factories and the loaded implementations. DrasiLib does
not load library paths from stored definitions.

`management::HostManagementResources` resolves the standard resource entries for
memory indexes, query-result catalogs, source progress, middleware, transactional
factories and configuration references.
It also resolves `sourceTimeMergeStorage`: a version-pinned, graph-owned
`SourceTimeMergeStorage` for one merger with exactly one declared `StateStore`
dependency. Bind that resource to the `drasi.continuous-model/source-time-merge` factory's
`storage` slot. The owner derives its scope from the constructing instance and
graph, retains acquired transactions through failed/cancelled construction, and
awaits cleanup before releasing them. It requires an independent persistent
atomic provider, not a volatile provider or another producer's shared
transaction. See [source-time recipes](../../docs/reference/time-merge.md#factory-owned-construction).

State stores are resource plugins (see above). `state_store(name)`
returns a host instance's store, for example to register it on a DrasiLib
instance with `DrasiLibBuilder::with_state_store` for query storage. A host
instance created by `with_provider_instance` records its actual implementation and configuration
version, so a `stateStore` entry can pin `implementation` and
`configurationVersion` alongside `provider`. Both pins are required together,
and mismatches remain resource-construction failures. The test helpers
`with_state_store` (unversioned) and `with_versioned_state_store` register
an in-process store directly.

Use `GraphConfigurationSnapshot::reconstructible_topology()` to extract a
factory-only definition with explicit resource entries. Captured object
properties are inspection data, not an automatic reconstruction contract, and
resolved secret values are never substituted into exported references. Restoring
configuration selects the same declared resource scope; it does not restore an
earlier processing position.

The `{"kind":"sourceProgress","component":"query","stateStore":"query-indexes"}`
entry creates a checkpoint resource for the named subscriber in the current graph.
Declare the query's own index resource (`indexes`) as its only dependency: the
query commits its checkpoints there, so the progress resource declares exactly
the durability that index resource declares, and the query refuses a progress
binding that declares a different one. Bind that resource ID to the subscriber
using `source_progress`; its replayable source reads it through its own port
view, without a binding of its own. The subscriber publishes its
actual recovered state; the entry cannot supply checkpoints, readiness or
durability claims. Resolution creates a separate owner per instance,
not a global cache keyed by component names. Sources across the boundary
must explicitly negotiate recovery-v1; plugin ABI compatibility is not
recovery support.
The `configuration` entry resolves environment references only; secrets come
from `secretStore` resources, so stored entries never hold a secret value.
Component configuration is still privileged; use an encrypted
`ConfigurationStore` when persisting it.

Persistence is a separate opt-in provider, such as
`RedbConfigurationStore` from the `drasi-config-store-redb` crate. Share one provider
across multiple instance IDs, and register the required factories on each
restart. Missing factories remain visible as failed declarations, not silently
removed components. See [managed configuration](../../docs/reference/managed-configuration.md)
for acceptance, reconstruction, snapshots and mutation-boundary contracts.

The `DrasiLib` facade also accepts single factory additions through
`add_component(addition)`.
Use `ComponentAddition::from_specification(specification, factory)` to supply
the implementation, or `ComponentAddition::declaration(specification)` followed
by `register_component_factory(factory)` when the implementation arrives later.
Declare output streams and connections explicitly. Sources use the
`Source` role; reactions use `Reaction`. Events, logs and inspection report
the role and implementation kind, not a second semantic kind. A query is a
`ContinuousModel` with its descriptor's `continuous_query` flag set.

The returned handle acknowledges declaration, not readiness. A failed source
constructor can leave its reaction waiting for the input connection; retry the
source before awaiting that reaction's creation. Ordinary `start_source` and
`start_reaction` retry failed unmanaged construction through the same graph.
For managed definitions, use `reconcile_desired_state`. Imperative additions
are not automatically adopted by a configuration store.

## Run a pipeline from a YAML seed

`examples/source-query-reaction.yaml` is the seed configuration for a complete
Source → Query → Reaction pipeline. It is a `DesiredInstance`, DrasiLib's
complete stored definition of an instance, generated by DrasiLib with
`desired_configuration`. `examples/yaml_pipeline.rs` loads the named
plugin libraries, commits the file to an empty temporary configuration store
with `RedbConfigurationStore::initialize_if_absent`, builds the instance from
that store, and runs it for the given number of seconds:

```sh
for p in drasi-source-counter drasi-continuous-model-query drasi-reaction-log; do
  cargo build --offline --lib -p $p --features $p/dynamic-plugin
done
cargo run --offline -p drasi-host-sdk --example yaml_pipeline -- \
  components/host-sdk/examples/source-query-reaction.yaml 8 \
  target/debug/libdrasi_source_counter.dylib \
  target/debug/libdrasi_continuous_model_query.dylib \
  target/debug/libdrasi_reaction_log.dylib
```

Use `.so` or `.dll` as appropriate. The log reaction prints the query's results,
`[ADD] {"value":2}` through `[ADD] {"value":10}`. Each component names
its plugin's exact package and version and stores the plugin's full descriptor.

## Fast-path measurement

`examples/plugin_fast_path.rs` runs a graph with bounded host input/output and a
separately loaded standard Continuous Arithmetic, on Tokio current-thread.
No admission, progress, transactions, durable pipes or subscriber recovery are
enabled. Each output is checked; 2,048 warmup events precede measurement.

```sh
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
cargo build --offline -p drasi-host-sdk --example plugin_fast_path --release
cargo build --offline -p drasi-continuous-model-arithmetic --features dynamic-plugin --release
DRASI_ARITHMETIC_PLUGIN="$PWD/target/release/libdrasi_continuous_model_arithmetic.dylib" \
  target/release/examples/plugin_fast_path 300000 32
```

Use `.so` or `.dll` as appropriate. The System-backed allocation counter measures
**host allocations only**, not the library's separate allocator. CPU, latency,
throughput and process RSS include calls and plugin work. For interleaved
baseline/current runs with separately built matching plugins:

```sh
python3 lib/benches/measure-fast-path.py BASELINE_HOST CURRENT_HOST OUTPUT.json \
  --baseline-plugin BASELINE_PLUGIN --current-plugin CURRENT_PLUGIN --events 300000
```

Keep the benchmark source, compiler, release profile and shared dependency
versions identical. The report retains binary/plugin hashes and every run; this
small arithmetic workload is not a production capacity benchmark.

The Drasi Host SDK is the host-side counterpart to the
[plugin SDK](../plugin-sdk/README.md). While the plugin SDK helps
authors **build** plugins, the Host SDK helps a host **load, validate and
run** them.

## Overview

A host uses this crate to:

1. **Discover** plugin shared libraries (`.so`/`.dylib`/`.dll`) in a directory
2. **Load** libraries of the plugin ABI (ABI 0.1.0) and validate their metadata and target; a library of any other
   ABI fails with an "unsupported plugin ABI" error
3. **Register** their component, bootstrap and provider factories in a
   `PluginRegistry`, from which a DrasiLib instance takes its factory
   registries
4. **Resolve, fetch and lock** published plugin artifacts (OCI registries,
   local directories, `file://` and HTTP sources)

## Modules

| Module | Description |
|---|---|
| `plugins` | Loaded plugins (`PluginLibrary`), factory and component proxies, providers, bootstrap and delivery-reaction support |
| `loader` | `PluginLoader` and `PluginLoaderConfig` — discovers and loads plugins from a directory; `scan_plugin_metadata` reads metadata without loading components |
| `plugin_registry` | `PluginRegistry` — registered plugins and the registries derived from them |
| `lifecycle` | `PluginLifecycleManager` — runtime loading with `PluginEvent`s |
| `management` | Host management resources for recipes and managed graphs |
| `registry` (feature `registry`) | OCI and local-directory plugin registries, resolution and cosign verification. The OCI client uses rustls with the process-default provider, which the application installs (the Host SDK installs none; without one, creating a client fails) |
| `fetcher` (feature `fetcher`) | Fetching plugin binaries by URI; HTTPS uses rustls with the ring provider and the bundled Mozilla roots |
| `lockfile` | `plugins.lock` records of resolved plugins |
| `watcher` (feature `watcher`) | Plugin directory watching |

## Usage

### Plugins

Plugin-side `PluginComponent` interfaces and shared messages no longer depend on
the runtime. This host package is where those operations become graph-owned
components, runtime configuration schemas and actual storage/progress bindings.
The plugin ABI is **0.1.0**, with wire version **1**. Rebuild plugin
libraries against the matching SDK; binaries built for another ABI major or
minor are rejected before any plugin callback.

Optional recovery-v1 source progress is the source's own port view, created by
the Host; the optional `source_progress` binding names only the
`QueryStateStoreResource` that keeps it. It is mutually exclusive with the
source's optional `admission` binding. The proxy retains the real local
owner for recovery assertions while the plugin receives a bounded, revocable
read-only capability. Progress support is an explicit capability, not a
consequence of ABI compatibility. See the [progress contract](../plugin-sdk/README.md#optional-read-only-source-progress).

Host unit tests also load a separately built, test-only SQLite replay plugin.
`make build-test-plugins` builds it, or use
`CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 cargo build -p drasi-host-sdk --example recovery_fixture`.
Set `DRASI_RECOVERY_PLUGIN` to select an explicit fixture path.

The `plugins` module loads graph factories:

```rust,ignore
use drasi_host_sdk::plugins;
use drasi_lib::graph::FactoryRegistry;

let mut factories = FactoryRegistry::standard();
if let Some(plugin) = plugins::try_load(path)? {
    plugin.register_factories(&mut factories)?;
    // Serializable plugin/factory/schema/capability discovery.
    let metadata = plugin.metadata();
    // Optional explicit participants for a TransactionalContinuousModelRegistry:
    let participants = plugin.transactional_factories();
} else {
    // The library does not export the plugin ABI.
}
```

`try_load` returns an error, **not** `None`, for partial entry points, bad
headers, missing metadata, incompatible versions/targets/schemas or unsupported
capabilities. `load` requires the plugin ABI. Plugin libraries are pinned for process
lifetime, including identified candidates whose initialization fails; hot
unloading is unsupported.

Loading, registry, fetch and lockfile operations return `HostError`: the
loader, the plugin registry clients (OCI and local directory), the fetcher,
lockfiles and `PluginRegistry::register_plugin`. Its text and source chain are
the cause's; `kind()` (`HostErrorKind::{Load, Registry, Fetch, Lockfile}`) says
which operation failed and `downcast_ref` finds a typed cause. Other Host SDK
APIs are graph component building blocks and return `anyhow::Result`:
factories, proxies, management resources, and the `PluginRegistry` methods
that build them from registered plugins (`query_factory`, `factory_registry`,
`bootstrap_factories`, `provider_registry`, `provider_configuration_schema`,
`transactional_continuous_model_registry`).

A query factory is registered once, under its own kind (`drasi.continuous-model/query`),
and accepts declared queries and their graph resources, including the result
catalog, so exported query specifications reconstruct through the same factory
registry. Declared and directly bound queries take the plugin's one camelCase
configuration; a declared query adds its `QueryConfig` declaration
(`queryConfig`), which the host keeps. Registration does not choose a query default. For builder/API queries,
explicitly pass `plugin.query_factory()?` to `with_query_factory`, or register
that selection with `register_query_factory`. Missing or ambiguous selection is
an error, never a fallback. See the
[query plugin guide](../continuous-models/query/README.md).

Plugin ABI 0.1 uses wire version 1: bounded MessagePack and bulk binary envelope
buffers. Build plugin libraries and the host from matching sources; unknown
wire versions are rejected before plugin entry. Response buffers remain
producer-owned while being decoded, then are released through their callback;
graph envelopes contain fully owned local values. JSON storage uses its own
v1 envelope definition. Both representations preserve event-local controls,
annotations and lineage.

`PluginComponentFactory` implements the existing `ComponentFactory` and, for explicitly
opted-in factories, `TransactionalContinuousModelFactory`. Its `specification(id,
configuration)` helper builds an exact graph recipe with plugin provenance;
`create_component` is configuration-only. Proxies implement the real
source, continuous model, reaction and service interfaces. `configuration()` reads the actual
component, not a second mutable registry. The graph publishes configuration at
construction and successful update boundaries rather than invoking getters
during in-flight data. Managed changes require explicit factory planning and
the component's update capability; creation support alone is insufficient.
Core currently rejects every `Rebootstrap` plan. The graph retains submitted
specifications and accepted update intent for pending/failed work.

The graph polls all asynchronous operations and owns cancellation. Control
operations use separate callbacks rather than waiting behind mutable data calls.
Step-scoped transaction requests are serviced inside the host's actual borrowed
`TransactionContext`, through a revocable mailbox with no commit API. No Rust
future, trait object, task-local, `Arc` or `Bytes` ownership crosses the C ABI.
See the [plugin SDK](../plugin-sdk/README.md) for authoring,
ownership, optional read/recovery/resource capabilities and their limits.

`PluginLoader::load_all` opens each candidate of a directory once, returns
the loaded plugins and preserves reported loading failures; a library without
the plugin ABI is reported as an unsupported plugin ABI.
Verification/allowlisting must happen before this call.

`PluginRegistry::register_plugin` retains factories under the plugin's
`<plugin-id>@<version>` registration identity. The graph factory registry and
optional transactional continuous model registry can then be obtained from that
same host registry. Metadata exposes each factory's role, ports, schemas,
configuration version and actual capabilities.

### Loading plugins

```rust,ignore
use std::path::PathBuf;
use drasi_host_sdk::{default_plugin_file_patterns, PluginLoader, PluginLoaderConfig, PluginRegistry};

let config = PluginLoaderConfig {
    plugin_dir: PathBuf::from("./plugins"),
    // Discovers every plugin via the shared `drasi_` prefix. Supply a narrower
    // list only if you deliberately want to load a subset.
    file_patterns: default_plugin_file_patterns(),
};

let batch = PluginLoader::new(config).load_all()?;
let mut registry = PluginRegistry::new();
for loaded in batch.loaded {
    let kinds = registry.register_plugin(loaded.plugin)?;
    println!("Loaded {}: {kinds:?}", loaded.file_path.display());
}
for (path, error) in batch.failures {
    eprintln!("Failed to load {}: {error}", path.display());
}
```

## OCI Registry and Signature Verification

The `OciRegistryClient` supports downloading plugins from OCI registries and optional cosign signature verification via `CosignVerifier`:

- Use `OciRegistryClient::with_verifier(config, verifier)` to enable signature verification on download
- The client uses the process-default rustls `CryptoProvider`. The application installs it before creating a client, for example `rustls::crypto::ring::default_provider().install_default()`; `OciRegistryClient::new` and `with_verifier` fail without one. The Host SDK installs no process-wide provider
- `VerificationConfig` allows configuring trusted identities (issuer + subject pattern)
- `download_plugin()` returns `DownloadResult` containing the plugin path and a `SignatureStatus` (`Verified`, `Unsigned` or `Tampered`)
- `PluginMetadata` now includes `git_commit` and `build_timestamp` fields for build provenance

### Registry compatibility

Every published artifact declares its ABI explicitly; compatibility is never
inferred from a package version, plugin type or missing field.

| OCI annotation | Meaning |
|---|---|
| `io.drasi.plugin.name` | Published plugin name (Cargo package without `drasi-`), not a factory kind |
| `io.drasi.plugin.abi-version` | The plugin ABI, read from the binary's marker at build time |
| `io.drasi.plugin.sdk-version` / `core-version` / `lib-version` | Cargo package versions |

Published `metadata.json` carries `package` (Cargo package name) and `name`
(published name). Cargo declares the latter as
`[package.metadata.drasi-plugin].name`; xtask refuses `kind` there.
Registry paths are `<registry>/plugin/<name>`, directory tags `plugin.<name>`.
A role-specific package may register only that role's kinds; a multi-role
package such as `drasi-mock` carries no role in its name. Kinds themselves
are always `<publisher>.<role>/<name>` and checked against the factory role.

`PluginResolver` rejects an artifact before download when its ABI is
missing or incompatible, using the same rule as the binary loader
(`loader::supported_plugin_abi`): the host's plugin ABI version (the same major
and minor before 1.0; afterwards the same major with an older or equal minor)
and the host target. Explicitly pinned references are checked the same way, and
the resolved digest is the one whose annotations were checked.
`download_plugin` then requires the manifest annotation, metadata layer and the
binary's own `drasi-plugin-abi=` marker to agree exactly, and
re-checks host compatibility before writing anything. `HostVersionInfo` carries
the host target; `abi_version()` reports the loader's plugin ABI. Artifacts
without these declarations must be rebuilt and republished with
`cargo xtask build-plugins` / `publish-plugins`, which read the marker from each
binary (including cross-compiled targets) and refuse, before using credentials
or uploading, any metadata that disagrees with it.

## Plugin Load Sequence

1. **Discovery** — scans the plugin directory for files matching configured glob patterns (the `DEFAULT_PLUGIN_FILE_PATTERNS` — `libdrasi_*` / `drasi_*` — match every plugin), groups them by base name (stripping all known extensions: `.dylib`, `.so`, `.dll`, `.rlib`, `.rmeta`, `.d`)
2. **Extension filtering** — for each plugin group, selects only cdylib files (`.dylib`, `.so`, `.dll`). Non-cdylib Cargo artifacts (`.rlib`, `.d`, `.rmeta`) are ignored. If multiple cdylib extensions exist for the same plugin, the plugin is reported as a failure (ambiguous)
3. **Library open** — `libloading::Library::new(path)` loads the `.so`/`.dylib`/`.dll`
4. **Plugin ABI** — a library without the plugin ABI's symbols is refused as an unsupported plugin ABI; an identified plugin library is pinned for the process lifetime
5. **Metadata validation** — the plugin's metadata, ABI version, target and declared capabilities are validated before its entry point runs
6. **Registration** — `PluginRegistry::register_plugin` registers its factories

### Plugin File Naming

Plugin shared libraries must follow the naming convention `lib<plugin_name>.<ext>` (on Unix) or `<plugin_name>.dll` (on Windows). The loader uses glob patterns to match plugin files:

- **Only cdylib extensions are loaded**: `.dylib` (macOS), `.so` (Linux), `.dll` (Windows)
- **Non-cdylib artifacts are ignored**: `.rlib`, `.rmeta`, `.d` files produced by Cargo alongside the cdylib are silently skipped
- **One cdylib per plugin**: If both `.dylib` and `.so` exist for the same plugin base name, the loader reports an ambiguity error and skips the plugin

`plugin_reference_from_filename` derives a canonical `plugin/<metadata.name>`
repository reference, preserving the complete package suffix:
`libdrasi_mock.dylib` becomes `plugin/mock`,
`libdrasi_bootstrap_provider_postgres.so` becomes `plugin/bootstrap-provider-postgres`,
and `drasi_continuous_model_query.dll` becomes `plugin/continuous-model-query`.
`LocalDirRegistry::search` and `resolve` use these references, not component
kinds. In particular, `plugin/source-*` does not match the multi-role
`plugin/mock` library, even though that library registers a source kind.

## Integration Tests

The host-sdk tests load real plugin libraries:

```sh
# Prerequisites: build the test plugins as cdylib shared libraries
make build-test-plugins

# Run the Host SDK tests
make test-host-sdk
```

## License

Licensed under the [Apache License, Version 2.0](http://www.apache.org/licenses/LICENSE-2.0).
