# Optional managed configuration

DrasiLib can accept desired component definitions, reconcile them with its
Computation Graph, and optionally commit every accepted definition
to an external transactional store. **Persistence is off by default.**

This is configuration durability, not automatic persistence of event data or
external effects. Index, journal, outbox and checkpoint providers retain their
own processing-state contracts.

## Lightweight and managed use

`DrasiLib::builder().build()` and preconstructed graph components
(`with_components`) work without a factory registry or configuration database.

Opt into management with the builder methods below. Each sets one setting
independently (the last call wins):

- `with_component_factories(FactoryRegistry)`: statically registered factories or
  factories supplied by the existing Host SDK.
- `with_configuration_store(Arc<dyn ConfigurationStore>)`: enables durable
  acceptance and restoration. Omitting it keeps managed definitions in memory.
- `with_management_resources(Arc<dyn ManagementResourceResolver>)`: constructs
  declared provider recipes. Database, plugin loading and key-management
  implementations remain outside drasi-lib.
- `with_parameters(BTreeMap<String, Value>)`: the parameter values of this run,
  which fill `${param:NAME}` references; they are never stored.
- `with_definition(GraphDefinition)`, `with_definition_yaml(text)` and
  `with_definition_file(path)`: seed the instance from a graph definition (see
  below).
- `with_provider_registry(ProviderRegistry)`: the provider factories the host
  offers for a definition's stores, secret stores and identity providers. Clones
  share one registry, so a factory registered while the instance runs is visible
  to the next compile. The Host SDK supplies one with
  `ProviderRegistry::definition_registry()`.
- `with_temporary_directory(path)`: where the instance may create temporary
  content; required only when its configuration uses it.
- `with_application_component(name, constructor)`: the constructor of a
  definition's `kind: drasi.<role>/application` component.
- `with_plugins(&registry)`: the component factories, provider registry,
  management resources and query factory a host's registered plugins
  supply, each only where its own method is not called.

The builder restores saved declarations and attempts their construction. It does
not require every component to construct successfully. Call `start()` to activate
configured auto-start components. Start/stop are runtime operations: restart
uses the persisted auto-start policies, not the last observed Running state.

`stop()` followed by `start()` resumes the same instance. `shutdown()` is terminal:
create a new instance to restart after shutdown. In lightweight direct-addition
mode the caller supplies new source/query/reaction objects again, with the same
processing-storage identities; opaque objects are not serialized automatically.
In persistent managed mode, supply the factories, resource resolver and
configuration store to the new builder. It reloads the accepted definition without
resubmitting `apply_desired_state`, including declarations whose factory is
temporarily unavailable.

### Seeding from a definition

A definition given to the builder seeds the instance. With the default memory
store it always does; with a durable store it does only when the store holds no
configuration for the instance, and otherwise the stored configuration is used
and the whole definition, `instance` included, is ignored.
`DrasiLib::seed_outcome()` reports which happened. Seeding compiles the
definition with the provider registry, the parameters and the temporary
directory of this run, allocates every component ID, and commits the complete
desired state (topology, configuration record, parameters, isolation
groups, stores and providers, defaults and `instance`) in one request
through the session's
`ConfigurationSession::initialize_if_absent`, which every store implements. The
authored settings it keeps are kept in normal form: a setting equal to its
default is left out, and a provider's `version` is the one the host resolved,
so a definition and its normal form store the same state. The definition is
not kept, and the builder never changes configuration that already exists.

The instance's ID is the builder's `with_id`, else the definition's
`instance.id`, else `drasi-lib`; a definition for a different instance is
refused. Every other stored `instance` setting applies unless the builder sets
it, which overrides it for that process only; the stored value is unchanged.

An application component (`kind: drasi.<role>/application`) is stored as a
component of DrasiLib's application kind of its role
(`drasi.source/application`, ...), whose specification records its output
streams, so a durable store keeps it. The specification does not name the
component: each creation finds the constructor by the component's current
name, so a rename with `id` changes nothing stored.
Whenever the graph creates it, DrasiLib calls the program's
`ApplicationConstructor` with an `ApplicationContext`: its name, ID, the
instance and graph IDs, the stream of each output port, a source's admission
service, its store (for a reaction with `delivery`, its `deliveryReaction`
resource, whose Host SDK object is a `DeliveryReactionResource`) and its
identity provider. `build()` refuses a declared application component without a
constructor, and a constructor for a name the configuration does not declare.
`DrasiLib::supply_application_component` supplies or replaces one later.

A `temporary: true` store gets a new subdirectory of this run's area of the
temporary directory, filled into the setting its plugin marks with
`x-drasi-location` when the store is constructed; DrasiLib removes the area at
shutdown. The stored entry never holds the location, so each run uses a fresh
one. A temporary store is volatile whatever its provider declares, as `memory`
is: its components get no saved source progress and their derived `volatile`
setting is `true`. `temporaryFile` state transfers still use the system
temporary directory (CW-136).

### Exporting a definition

`DrasiLib::export_definition(ExportOptions)` writes the stored configuration
back as a graph definition in
[normal form](graph-definition.md#normal-form-and-export). It reads only
the stored desired state, never the running graph: each component by its role
section and name with its `kind`, `version` and `config` (derived settings left
out, component IDs written as names, references in their `${...}` spelling),
its inputs in rank order, each setting the author wrote (even one equal to its
default, so that a later change of `defaults` does not move it) or that differs
from its default, the
declared stores and providers, the isolation groups, `defaults`, `instance`
and `parameters`. It
writes no generated component, resource entry, port or default stream, never a
secret (the stored state holds only references) and never the value an
environment or parameter reference last resolved to. `ExportOptions::exact()`
also writes every component and step `id` and `instance.id`;
`ExportOptions::authored_ids()` writes only the component and step `id`s the
author wrote, which the configuration record keeps (`ComponentRecord::authored_ids`),
so a write-back keeps them without turning an allocated ID into an authored
one. An input the author wrote with `initialState: true` is written back with
it under every option: the configuration record keeps it
(`ComponentRecord::authored_initial_state`), because a connection without a
state lane does not, and a later change that keeps the subscriber matches it
against its producer then (M1.d). A state that holds
what a definition cannot say (a custom resource entry, a resource with no
recorded origin, an external pipe, an object the program supplied) is refused
with an `ExportRefused` that lists every item. Seeding an instance from an
export and exporting it again gives the same document, and compiling an export
gives the stored state back apart from the IDs DrasiLib assigns.

`DrasiLib::normalize_definition` returns a definition's normal form, its
omitted versions filled from the instance's registered factories, and
`DrasiLib::definition_schema` the definition schema with one `config` branch
for each registered kind. A branch's `config` schema is the one the kind's
plugin publishes (`ComponentFactory::configuration_json_schema`, a provider's
`ProviderDescriptor::json_schema`) without its derived settings; a plugin's
carries each field's description, default, range and allowed values, a
bootstrap provider's included. Each value
position that takes a
[reference](graph-definition.md#values-and-references) is written
`if <reference> then <reference text> else <value schema>`, with the
position's description and default beside it; a secret setting takes only a
secret or environment reference, and a position that names a component, or
text outside `config` that is not such a setting, refuses one.
`definition::export`, `definition::normalize` and
`definition::definition_schema` are the same over a `DesiredInstance` and a
`CompileContext`.

Hosts that initialize from a startup file only once can also use
`RedbConfigurationStore::initialize_if_absent` before building the instance.
`initialize_if_absent_with` evaluates a fallible seed only for an uninitialized
namespace, so obsolete startup definitions do not block accepted stored state.
Both retain exclusive ownership through the presence check and atomic commit.
Record presence, not revision zero, distinguishes initialization: accepting an
unchanged empty definition legitimately keeps revision zero. Seeds use the same
`DesiredInstance::normalized()` validation and canonical ordering as ordinary
acceptance; normalization never constructs components or providers.

Dynamic libraries are **not required**. Static factories work equally well.
For dynamic plugins, the application loads/verifies libraries with Host SDK at
startup and passes `PluginRegistry::factory_registry()`. Core never
downloads or opens an executable library based solely on persisted data.

The Host SDK's
[`managed_instance` example](../../components/host-sdk/examples/managed_instance.rs)
opens/restores a named instance using a caller-selected plugin library and
externally provisioned encryption key, and optionally applies a JSON desired
definition. It demonstrates the real APIs without requiring a Server or another
public wrapper class.

### Host-owned components

A host may add components, stores and providers of its own for a feature it
provides; Drasi Server's live views are one SSE reaction
per instance, whose token comes from a secret store of the Server's own. The
program declares the host with `DrasiLibBuilder::with_host_owner("drasi-server")`,
and the host changes its parts with `DrasiLib::apply_host_change(HostChange {
owner, put, remove }, request_id, expected_revision)`: `put` is a definition
holding only components and stores, secret stores and identity providers,
each named with the owner's prefix (`drasi-server.`) and merged in as a whole;
`remove` names the owner's components, stores or providers. A refusal is
located under `put`. It is one configuration change, journaled with
`ConfigurationChange::owner` and published like any other; each part is
stored with its owner (`ComponentRecord::owner`, `DesiredProvider::owner`),
which the configuration-changes source publishes. Host components run in the
instance itself; reading an isolated component goes through a generated
bridge. Until inputs can be rebound in place (CW-94), a change of the inputs
of a built component whose factory binds its own inputs recreates it.

The author's definition never holds them: an export leaves them out, a name
that begins with a declared host's prefix is refused, a definition that names
one as an input or a store names an unknown one, and the host's secret stores
do not count for an unqualified `${secret:NAME}`. Applying, merging or
previewing the author's definition, or `remove_component`, never adds or
removes one; when the author's change removes a component a host component
reads (a rename without `id` is a removal), the same change drops that input,
and a rename with `id` keeps it under the new name. Instance-wide settings
such as `defaults` apply to them too. `apply_desired_state` and snapshot
restore take the whole state, host parts included.

### QoS resource entries

Managed definitions can use `DesiredPipe::Qos` and a graph-owned `qos` resource
entry. `HostManagementResources::with_state_store(name, provider)` registers
external processing storage for durable channels; a volatile channel needs none.
The same provider can back query resources with
`{"kind":"stateStore","provider":"processing-storage"}`.
These are independent of the configuration store. Factory `record_schemas()`
supplies executable validators for custom persisted records. See the
[QoS guide](pipe-qos.md) for the complete entry and retention rules.

## Resource dependencies

`DesiredTopology.resource_dependencies` maps each dependent resource to its
required resource IDs and roles. It is optional; independent resources retain
their existing behavior. For example:

```yaml
resource_dependencies:
  outgoing-journal:
    processing-storage: StateStore
```

The graph validates missing resources, roles, cycles and ownership before
effects. A borrowed resource cannot depend on graph-owned storage, because the
graph cannot control the borrowed user's lifetime. Providers construct before
their users; cleanup runs in the opposite dependency order. Failed or cancelled
cleanup retains the provider and blocks replacement. A failed constructor blocks
its descendants, not unrelated resources.

Resolvers opt into `resolve_with_dependencies`; constructors can implement
`construct_with_dependencies`. They receive only the actual handles named in
their declaration, not a global registry. Existing implementations reject a
nonempty dependency context by default. `management::resource_constructor`
binds a recipe for graph-owned deferred construction without starting a second
management service.

Changing a provider reconstructs its transitive resource users and affected
components. Removing a referenced provider rejects unless its users are removed
explicitly or through cascade. Subset snapshots include transitive prerequisites;
inspection exposes resource-to-resource links. Direct builders support
`resource_dependency`, and desired definitions expose
`resource_construction_order` for validation.

For a recipe change with constructed component users, the resolver's
`ManagementResourceResolver::plan_update` plans the change; the default
refuses every update. `HostManagementResources` plans a changed state store,
secret store or identity provider entry from the change of its fingerprints,
computed over the entry as stored (`graph::stored_configuration`: a
reference as written, a secret as a placeholder), with
`graph::resource_update_plan`. A resource has no operation that takes a
change in place, so every accepted change builds it again (`Recreate`) and
rebuilds its running users over it:

- A state store's `runtime` change, or a change no fingerprint sees (a
  `live` setting, a secret's value, which secret a reference names), is
  `Preserve`: the users get a new generation and keep their state.
- A state store's `state` change (every unmarked setting), or another kind,
  version, configuration version, provider instance or `temporary`, is
  `Reset`: it discards the data its users keep there, which changes their
  recovery domain, so it is refused unless the `retire` directive retires
  that domain ("a state change of resource … discards the data its users
  keep in it, which changes their recovery domain; only the `retire`
  directive allows that").
- Any change of a secret store or identity provider (an identity provider's
  `context` included) is `Preserve`: the components that use it are rebuilt
  and keep their state.

Only running users are checked, so a change to a resource none of them uses
is accepted without a plan. The plan retains the graph-owned resource's ID,
role, ownership and binding interface; a borrowed resource is never updated
live. Users do not reconfigure their injected provider or approve its
configuration: their unchanged recipes are reconstructed as dependency
effects, and their registered factories must accept `Recreate` with
`Preserve`. A user with an incomplete accepted update, or one not built by a
factory, refuses the change. A changed value behind an unchanged reference
is not a change of the entry. Concurrent changes to a user's own
configuration require its ordinary factory assessment and a compatible
`Recreate`/`Preserve` plan. The role standards describe each kind's plan:
[state stores](../../components/state-stores/STANDARD.md#updates),
[secret stores](../../components/secret_stores/STANDARD.md#changes-to-the-entry)
and [identity providers](../../components/identity-providers/STANDARD.md#changes-to-the-entry).

Acceptance persists the desired provider recipe and original request receipt
before cleanup or construction. Failed cleanup retains the old owner; failed
replacement retains the accepted target for retry. Reopening a durable instance
constructs that target directly, not the superseded provider first. Replacement
is break-before-make, not atomic or zero-downtime, and public-waiter cancellation
does not cancel the management owner's work. Borrowed providers remain outside
this configuration and lifecycle authority.

Reconciliation may finish its pass while replacement users are still `Starting`.
Observe their lifecycle/readiness and `management_status().converged()` before
using the replacement; a receipt or completed construction alone is not readiness.

This is ownership ordering, not permission to discard processing obligations.
It neither migrates storage nor proves arbitrary path/identity changes safe
across accepted-definition restart.

## Desired-state API

`management::DesiredInstance` (stored version 3,
`DESIRED_INSTANCE_VERSION`) contains a `topology` describing managed
components, their connections and resource recipes, and the authored
`providers`, `defaults`, `instance`, `parameters` and `isolation` groups.
A record of another version is refused before any other field is read, and
is not migrated: "unsupported desired instance version …; this release reads
version 3. Configuration written by earlier releases, including their source
and reaction records, is not migrated: use fresh configuration and state
without deleting the old data" (`UnsupportedDesiredInstanceVersion`). Each
component has
its own `lifecycle.auto_start` policy. Facts only configuration needs, such as a
component's authored description and bindings, the rank order of its inputs
where its plugin keeps none, the component a generated component serves and
what each generated resource entry was generated for, are
kept in the `configuration` record (`ConfigurationRecord`), keyed by component
and resource ID; the running graph never receives them. Management prunes the
record when a component or resource is removed and refuses an entry for one the
topology does not declare. `DesiredInstance::from(topology)` creates
an instance-scoped definition from an assembled topology.

```rust,ignore
let previous = drasi.desired_configuration()?;
let receipt = drasi.apply_desired_state(
    previous.revision,
    "unique-client-request-id",
    desired,
).await?;

assert!(receipt.durable); // only when a ConfigurationStore is configured
let status = drasi.reconcile_desired_state().await?;
if !status.converged() {
    // Inspect status.error, status.resource_errors and component observations.
}
```

The supplied definition is authoritative for its managed members:

- Omitted managed components and resources are removed.
- Unchanged healthy components are preserved rather than reconstructed.
- Changed definitions use the Computation Graph's scoped reconciliation.
- Missing factories and constructor failures remain declared and inspectable.
- Registering an unavailable factory later triggers another reconciliation pass.
- Failed cleanup remains visible and retryable; persistence does not make
  lifecycle effects atomically rollbackable.

Generated query helper components and the internal observability source are runtime
implementation details, not user reconstruction recipes. In memory-only mode,
unmanaged object-injected components may coexist; applying managed definitions
does not implicitly adopt or delete them. Conflicting component or resource IDs
are rejected. All members belong to the same Computation Graph.

In persistent mode, preconstructed builder components and ordinary imperative
configuration mutations are rejected with guidance to use `apply_desired_state`;
a builder definition is the supported way to seed such an instance.
They cannot be promised automatic reconstruction. Use factory specifications for
sources, queries, continuous models and reactions. Controller operations also reject
configuration writes to managed members that bypass this API. Read-only inspection, data processing
and runtime start/stop remain available.

This is an explicit contract: metadata on an arbitrary Rust object is not a
constructor. Component `configuration()` getters do not make such an object
automatically restorable.

### Changing recovery storage and its users

Standard Host and Server resolvers reject changes to persistent recovery domains
before acceptance unless the runtime can prove safe retirement. This includes
storage paths, producer definitions, destination membership, removal and downgrade.
Connected components and resource dependencies belong to the same domain;
unrelated domains and lifecycle-only settings remain independently editable.
Resolvers implementing persistent services must implement `validate_transition`,
and wrappers must forward it. Missing live resources never mean empty storage.

Verified drain supports constructed shared-storage domains, standalone persistent
QoS journals, initialized built-in queries/transaction sequences, and
delivery reactions with validated completed ledgers and successful storage cleanup.
Bootstrap providers must supply their own positively stopped retirement gate;
source-progress resources must match their actual processing owner. A store
of the domain that no component processes on, such as a default store that
holds only checkpoints, journals or component progress, needs no processing
owner, and an output-snapshot policy holds no state; both retire with the
domain. A refusal names a resource the drain cannot retire.
Quiesce producers and stop the instance after handling its outstanding output,
then submit the desired change. Ordinary stop may interrupt an active handoff
and require reconstruction. The graph
verifies successful component stop, blocks restart/configuration mutations, and
holds the actual storage-group gates while checking producer output, every live
journal's required cursors, and scheduled work. Stopped status alone, unused
storage declarations, or an unlocked progress sample are insufficient.

These leases remain held through configuration commit and authoritative readback.
A confirmed rejection releases the same old owners. Acceptance fences them and
reconstructs changed domains, preserving provider recipes even for same-path
replacement. A reconstructed component starts from its domain's new state:
its outputs are numbered again from that state, not after the outputs of the
object it replaces, and its subscribers, in the same domain, are rebuilt with
it. Each reads its input journals from their retained start, as a new
subscriber does. A store that moved starts empty, so what the domain kept
there is gone: a component rebuilds what it can from those journals and its
starting state. Uncertain acceptance retains the leases until reconciliation can
read authoritative state. Cancelling a waiting API caller does not cancel the
management owner. Abandoning the proof itself fences affected ownership and
requires instance reconstruction; it never grants permission to discard work.
Explicit shutdown can revoke its own held storage gates only after terminally
closing the owners; it does not resolve or overwrite uncertain configuration.
The next instance restores whichever definition the store actually accepted.

Server returns HTTP 409 `CONFIGURATION_TRANSITION_REQUIRED` for a definite
pre-acceptance refusal, with no new revision or receipt. HTTP 503 unconfirmed
configuration is different: consult the request receipt and reconcile after
storage recovers. Unsupported providers, pending output or timers without explicit
loss permission, and unavailable initialization remain refused. Replacing storage is not data migration, and
acceptance still does not promise that the replacement can become ready.

### Explicit loss-authorized removal

The one-time `retire` directive of an apply request
(`ApplyOptions::directives`, `Directive::Retire`) permits abandonment of
pending obligations only when removing complete recovery domains: it
authorizes, at the current configuration revision, exactly the members of
every domain the request changes. All of them must be absent from the new
topology; connected unmanaged users and in-place reuse are refused. The
authorization requires a durable store and is recorded in the request's
journaled change and idempotency receipt, never in the desired state. The
identical request remains retryable; a later request grants itself no
permission.

The same actual storage gates and graph freeze remain mandatory. Permission
relaxes pending-work checks and permits a previously failed processing operation
on an actually stopped component, never failed cleanup or unhealthy transaction
owners. A subscriber may abandon partial/unknown completion only after its
actual delivery storage has successfully closed. Bootstrap stop and actual
provider/progress identity requirements are unchanged.

Accepted removal does not delete/reset journals, indexes, checkpoints or business
state, acknowledge input, or undo external effects. Restart follows the accepted
removed topology; explicitly restoring the original definition later can replay
the intact work. There is no reset/reuse mode, migration, or permanent storage
tombstone. Definite rejection resumes old owners; unknown acceptance retains
the leases until authoritative resolution or terminal shutdown.

## Acceptance, realization and retries

The management driver serializes configuration requests. It commits the target
definition and idempotency receipt **before** invoking factories or applying
graph lifecycle changes. It then reconciles in an owned task, so cancelling the
caller waiting for a response or a reconciliation pass does not abandon accepted
work.

`AcceptanceReceipt` contains the request ID, definition revision, `durable`,
the identities an authoring request assigned (`creation`) and the
configuration change the request produced (`change`, none when the request
changed nothing and carried no directive; `updates()` lists the component
updates it accepted).
Acceptance does not mean readiness. `management_status().await` combines the last
management pass with live component observations; `reconcile_desired_state()`
waits for another pass. Inspect operation, resource and component failures rather than
treating an accepted request as a fully operational graph.

If loading or validating the initial saved definition fails, the builder still
attempts to close the acquired configuration session. A failure to close does
not replace the original error: `DrasiError::downcast_ref` can recover the
original typed cause, and an attached `OperationFailures` ("configuration
restore cleanup also failed") retains the cleanup cause for separate
inspection. If closing succeeds, the original error is returned without a
cleanup-failure wrapper.
This preserves diagnostics; it does not claim that failed cleanup released
ownership or that cancelled management close is fully resolved.

Definition revisions differ from the Computation Graph's `GraphRevision`.
Expected-revision checks prevent lost concurrent updates. Reusing a request ID
with the same definition returns its original receipt and change; different
content under that ID is an error. An identical current target keeps the
definition revision, records no change and restarts no healthy component.

### Change records and comparison

A configuration change compares stored configuration, not the live objects or
their observations. `management::configuration_records` splits a desired state
into records:

| Record | Contents |
|---|---|
| Instance | Instance settings |
| Graph | Graph ID, defaults, parameter declarations, pipe requirements and isolation groups |
| Resource | One resource ID's declaration, entry, dependencies, generated origin and declared store or provider, including an unused declaration |
| Component | One component ID's stored recipe, bindings, ports, streams, lifecycle and recovery settings, control inputs, subscriptions and authored metadata |
| Connection | One connection's pipe and policy |

Generated components and resources participate in the comparison like authored
ones. An environment or parameter reference belongs to the record containing
its setting and is compared by expression: changing the expression is an update
even if both expressions resolve to the same value.

`management::diff` returns additions, updates with before- and after-images, and
deletions with before-images, ordered by record kind as above and then by key.
It is pure and deterministic. Use `diff_in_run` for states saved in different
runs: it refreshes both states' references with this run's environment and
parameters before comparing, so a new environment value alone is not treated
as an authored edit. Plain `diff` assumes that refresh has already happened.

`management::apply_change` checks each operation against the current records:
an addition must be absent, and an update or deletion must match its
before-image. Applying the diff reconstructs the target's configuration facts;
a self-diff is empty, the inverse reconstructs the original facts, and
successive changes compose. This does not migrate stored formats or advance a
revision: `apply_change` keeps the base state's format versions and runtime
graph revision. The management driver assigns definition revisions at
acceptance and attaches update plans and directives.

See the [record implementation](../../lib/src/management/change.rs) and its
[change-law tests](../../lib/src/management/change/tests/properties.rs).

### The configuration change journal

Every accepted request, whichever API it arrives through (seeding,
`apply_definition`, `make_values_permanent`, `apply_host_change`,
`apply_desired_state`, `apply_configuration`, `create_managed_component(s)`,
`create_components`, `add_component`, `remove_component`,
`restore_configuration_snapshot`, the query calls, the start-time resolution
of references), is committed by one
driver step that computes its configuration change
(`management::configuration_change`): the operations from the current stored
state to the proposed one, the plan of each accepted component update, and the
request's one-time directives. Each component the change deletes is erased
after the commit, like a directive: the erasure stays pending in the journal
until the reconciliation that removes it records its completion.
The store writes the change as an immutable journal entry in the same
transaction as the new state and the receipt, so each revision has exactly one
entry. Folding `apply_change` over the journal from an empty configuration
gives the stored state. A request that changes nothing and carries no directive
keeps its revision and writes no entry; one with directives and no difference
gets a revision and an entry.

`configuration_changes(after_revision)` returns the changes after a revision,
oldest first. The memory store keeps the latest 1024 entries, and more only
while its oldest entry has an incomplete update or directive; asking for
changes it does not hold fails with `ManagementError::ChangesNotRetained`.
The redb store keeps every entry.

Accepted component updates are not a list of their own: they are the planned
component updates of the journal that `complete_updates` has not marked
complete (`CommittedConfiguration::pending_updates` derives them). After a
crash the driver reloads the committed state and these incomplete updates, and
reconciles as before. `StoredConfiguration` implements these rules for a store
that keeps its records in memory or as one document; `management::journal`
holds the checks a store with its own tables reuses.

When a store reports an uncertain commit outcome, the API does not guess success
or rejection. Use `configuration_receipt(request_id)` and the current committed
definition, or repeat the same request. A failed acceptance before commit cannot
start constructing its components. The driver reloads authoritative state even
when the commit response fails: a confirmed new definition becomes the live
target without restarting the instance. If confirmation is unavailable or
inconsistent, `desired_configuration()` returns an error and status cannot claim
convergence. `reconcile_desired_state()` reloads the store before retrying.

Resource replacement follows the same scoped processing boundary as component
replacement. The graph pauses affected work, stops dependent owners and closes
the old graph-owned resource before invoking its replacement resolver. The new
target is visible while construction is pending. Failed construction leaves a
retryable, nonconverged resource, not a requirement to open two exclusive owners
of the same database or listener. Unrelated graph branches remain running.
Resources returned with an incorrect role are never injected; the graph retains
cleanup responsibility for graph-owned instances, including failed cleanup.

Factories must obey the existing cancellation-safe construction contract.
Graph-owned resource resolution defaults to 30 seconds and uses the instance's
`resource_construction_timeout_ms` setting (`resourceConstructionTimeoutMs` in
`DrasiLibConfig`). It must also be cancellation safe.
Unavailable resources remain identified in the management report and graph
observations. Call `shutdown().await` to finish graph cleanup and release the
instance's exclusive configuration-store session; it is not equivalent to
merely dropping a Rust handle.

The management actor releases the instance lifecycle gate before waiting for
graph construction and startup. Its pending reconciliation future stays owned
if stop interrupts that wait; the actual result is consumed before accepting
another configuration change. New/reconstructed members are submitted with
activation deferred, then started only when the current instance intent permits
it. Stopping a gated construction does not erase its accepted definition or
receipt. Later reconciliation/start can retry acknowledged incomplete construction
without adopting an unmanaged component or replaying a configuration request as new.

Configuration-store acceptance and protected retirement checks still serialize
their authoritative decision. A stop request does not justify abandoning an
uncertain durable commit, closing storage beneath processing, or force-aborting
an arbitrary call.

### Reconciliation order

The controller orders the steps of an accepted change by its data
dependencies (connections, subscriptions and resource dependencies), never by
IDs or storage order. With the `test-support` feature,
`drasi_lib::test_support::reconciliation` records the steps it executes, and
its `checks::Rule` values are these rules:

| Rule | Order |
|---|---|
| `ResourcesBeforeUsers` | A component is created, updated or started only after every resource it uses that the change constructs |
| `UsersBeforeRelease` | A resource is released only after every user the change retires |
| `ResourceDependencies` | A resource is constructed after the resources it depends on, and released before them |
| `ProducersBeforeSubscribers` | Of a producer and its subscriber that one commit creates (new or replaced), the producer is created first |
| `BindAfterEndpoints` | A connection is bound after each of its endpoints the commit creates |
| `UpstreamBindsFirst` | Of two connections in a chain that the change binds, the upstream one is bound first |
| `SubscribersRemovedFirst` | Of a subscriber and its producer that one commit removes or replaces, the subscriber is stopped and disposed first |
| `UnbindBeforeRemoval` | A connection of a component the commit removes or replaces is unbound before that component is stopped and disposed |
| `ReplaceRetiresFirst` | A replaced component is retired before its commit and created again after it |
| `RestartAndUpdateOrder` | A restarted component is stopped before it starts again, and an update is applied after its commit |
| `DirectivesAfterCommit` | The directives run after the commit, in their accepted order |
| `StartAfterBinds` | Nothing starts while a connection in its part of the graph, whose endpoints are built, is still to be bound |
| `ReadersStartFirst` | A subscriber starts before its producer, unless its connection requires the producer to be running first (`requiresRunning`) or it waits for another producer it requires running |

A deleted connection whose subscriber stays and is not running takes with it
the changes that subscriber has not read; a preview lists those connections in
`ConfigurationChange::erased_unread`.

## Shared encrypted redb storage

The external `drasi-config-store-redb` crate exposes `RedbConfigurationStore`:

```toml
drasi-config-store-redb = "0.1"
```

Inside this workspace, depend on it through the workspace
(`drasi-config-store-redb.workspace = true`).

```rust,ignore
let store = Arc::new(RedbConfigurationStore::new("graphs.redb", key_from_host)?);

let a = DrasiLib::builder().with_id("a")
    .with_component_factories(factories.clone())
    .with_configuration_store(store.clone())
    .build().await?;
let b = DrasiLib::builder().with_id("b")
    .with_component_factories(factories)
    .with_configuration_store(store)
    .build().await?;
```

One provider/database supports many instance IDs in one process. Each instance
has one active configuration owner. Clone/share the provider; do not separately
open the same redb file for each instance. redb holds the process-level database
lock; concurrent independent processes sharing the file are not supported.

Commits use redb transactions with `Durability::Immediate`. The current
definition, its journal entry and the request receipt commit together.
Snapshots are atomic immutable copies of committed configuration.
Request/snapshot records and journal entries are retained; there is no
automatic history pruning unless receipt expiry is explicitly enabled, which
expires receipts only. Databases in formats other than 9 and 10 are refused,
not migrated: "unsupported configuration database format …; this release
reads formats 9 and 10. Databases written by earlier releases, including
their source and reaction records, are not migrated: use a fresh database".

All definition, journal, receipt and snapshot values use authenticated XChaCha20-Poly1305
encryption. The host supplies a 32-byte key; no key or plaintext fallback is
stored in the database. A key-check record rejects the wrong key at open.
Instance/request/snapshot names remain visible as table keys. Use appropriate
filesystem permissions and a real external key provider. Losing the key loses
access to stored configuration.

### Bounded request history

Default stores and memory-only management retain arbitrary request IDs and their
original receipts indefinitely. Applications opting into expiry use
`RedbConfigurationStore::new_with_options(path, key, ConfigurationStoreOptions {
receipt_batch_capacity: Some(capacity) })`, with a caller-chosen `NonZeroUsize`.
This bounds accepted receipts **per instance**, not total database bytes:
definitions can vary in size, and snapshots and instance namespaces remain separate.

Obtain each new operation's ID with `drasi.new_configuration_request_id().await`
(or `ConfigurationSession::new_request_id`). Save that ID and reuse it for all
retries of that operation. Do not generate a replacement ID to resolve an uncertain
outcome. The helper also works without expiry, returning an ordinary UUID.
The management driver refuses ID generation while acceptance is unconfirmed.
For one-time initialization, obtain an ID from a temporary configuration session,
close that session, then supply the ID to `initialize_if_absent`.

Expiry IDs identify a persisted namespace and batch. A batch accepts at most
`capacity` distinct requests, including accepted no-op changes. Once full, generating
another ID atomically removes that batch's receipts and advances the batch number.
All its IDs expire together, including generated-but-unused IDs. This is **not**
a time-to-live or sliding retention window. An unused ID submitted to a full batch
returns `RequestBatchFull`; old/foreign batch IDs return `RequestExpired`.
Arbitrary or malformed IDs return `GeneratedRequestIdRequired`. Reusing a retained
ID still returns its original receipt, or rejects changed content.

Expiry means the old outcome is no longer available, **not that it failed**.
Inspect the current committed definition and decide whether a genuinely new
operation is appropriate. Expired IDs never become fresh requests after ordinary
reopening; constant-size batch metadata replaces permanent expired-ID tombstones.
Snapshot restoration does not rewind this metadata.

Enabling expiry on an existing database expires its legacy receipts immediately,
while preserving current definitions and named snapshots. It updates the database
format so older software cannot reopen it under indefinite-retry semantics.
The capacity is persisted; reopening requires the same explicit policy. Disabling
or resizing it is rejected rather than silently changing retry guarantees.
Standard Host/Server configuration recipes do not expose these owner options.

### Snapshot cleanup

`list_configuration_snapshots(after, limit)` returns a bounded page of names and
saved revisions, without returning definitions. Pass the last returned name as
`after` to read the next page, which starts after that name; ordering is
provider-defined.
`delete_configuration_snapshot(name, expected_revision)` removes only the matching
saved revision, returns false for an absent name, and rejects a revision mismatch.
Both memory management and redb support these operations. There is no automatic
age-based deletion. Cleanup does not change current configuration, request
receipts, processing state, or external effects.

### Encryption-key rotation

`store.rotate_key(key).await`, with the replacement 32-byte `key`, atomically
re-encrypts all live values,
including journal entries and receipt-policy metadata, in one immediate-durability transaction.
Close every configuration session first, normally through each instance's
`shutdown().await`. Rotation refuses live sessions and blocks new opens until
the actual storage worker finishes, even if its waiting caller is cancelled.

Provision the replacement key externally **before** rotation and retain both keys
until success or reopening confirms the active key. A precommit failure preserves
the old key. A failure with an uncertain commit result fences the provider:
drop/reopen it with the externally retained keys to establish which is active,
rather than attempting writes with an unconfirmed in-memory key.

Rotation reads and rewrites one record at a time but an atomic rewrite can need
substantial temporary disk space. It does not re-encrypt old free pages, backups,
or filesystem snapshots and is **not secure erasure** of old ciphertext. Backup
key retention and secure disposal remain operator responsibilities.

## Secrets and snapshots

Resource entries (`drasi_contracts::resources::ResourceEntry`) never hold a
secret value: the `configuration` entry has no settings and resolves only
environment references, and secrets come from a `secretStore` entry naming a
secret-store provider (a provider factory, a host instance, or an object the
program registered with `HostManagementResources::with_application_provider`).
Graph fields keep references such as `secret:DB_PASSWORD`; values resolve
during construction. Changing a `secretStore` entry causes dependent
components to be reconciled with the new resolver.

`desired_configuration`, `snapshot_desired_configuration(name)` and
`load_configuration_snapshot(name)` are **privileged Rust APIs**. Their returned
definitions may contain literal secrets in component fields.
The database stores them encrypted, but returned Rust values are plaintext.
Do not log or serve them through unprivileged endpoints. Public topology
inspection remains separate.

`restore_configuration_snapshot(name, expected_revision, request_id)` applies an
old definition as a new accepted revision. It does not rewind processing state,
index data, credentials held in external vaults, or external side effects.
Existing state/configuration compatibility checks still apply.

## Environment and parameter references

A graph definition may write `${env:NAME}`, `${env:NAME:-default}` or
`${param:NAME}` as the value of a setting outside `config` (a capacity, a size,
a timeout, a policy flag), and `${param:NAME}` inside `config`, also inside a
longer string. Where the graph's shape is written (names, kinds, stores,
connections) a reference is refused. The desired state holds the value each
reference last resolved to; the configuration record
(`DesiredInstance.configuration.references`) keeps each reference as written,
with its field and the place its value lands, and `DesiredInstance.parameters`
keeps the parameter declarations.

Every `start()` resolves them again with the current environment and the
`with_parameters` values, whether the configuration was seeded in this process
or loaded from the store. A changed value is assessed through the component
factory's update plan, as an apply would, then stored as a new revision, with
its journal entry, and applied before anything starts. A reference that does not resolve, or a change
that is refused, refuses the start, naming the field and its reference.
Environment references inside `config` and secret references stay references
and resolve when their component is built.

## Implementation boundaries

`ConfigurationStore` / `ConfigurationSession` are narrow transactional interfaces,
not generic key-value writes: a store that permits partial writes is not
sufficient for durable configuration acceptance.
Custom session wrappers must forward request-ID generation and snapshot
housekeeping to preserve their provider's policy. Snapshot housekeeping defaults
to an explicit unsupported-operation error for providers that do not implement it.

`HostManagementResources` resolves the shared resource entry kinds, such as
memory stores, middleware, transactional registries and configuration
resolvers, and refuses other kinds by name
(`drasi_lib::management::UnsupportedResourceEntry`: "this resolver does not
resolve resource entries of kind `…`", or "resource entry kind `…` is
resolved by DrasiLib, not by a host resolver" for the `inspection`,
`configurationJournal` and `scheduling` entries DrasiLib resolves itself).
Applications supply additional `ManagementResourceResolver` implementations
for their own `custom` entry identifiers (not plugin factory kinds).
No opaque provider object is inferred from its type or serialized as a pointer.
Plugin factories come from libraries loaded or linked through the Host SDK; a
library of any other ABI is rejected.

`add_component` adds one component, an owned object or a factory
declaration, through the same acceptance path as `add_components`, which
takes a `ComponentBatch`; `create_components` accepts a process-local batch
of factory declarations, and `create_managed_component(s)` reconstructible
recipes.
`GraphConfigurationSnapshot::reconstructible_topology()` exports explicit
component/resource/pipe recipes and preserves secret references, rejecting opaque
external objects rather than inventing configuration. Host's
`with_versioned_state_store` binds actual implementation/configuration versions
for pinned state-store recipes; an unversioned registration cannot satisfy them.
A durable source-time merger keeps its buffer in a `sourceTimeMergeStorage`
resource entry, which names the merger by its component UUID (`component`)
and the store that holds the buffer (`stateStore`, the entry's one
`StateStore` dependency). DrasiLib generates the entry when a graph definition
puts the merger on a durable store; see
[In a graph definition](time-merge.md#in-a-graph-definition).
`HostManagementResources` resolves it, for Drasi Server as for any other host.
The storage serves only its own instance, graph and component, and one
constructed merger at a time; it keeps a transaction it acquired, even when
construction fails or is cancelled, until graph cleanup releases it.
Restoring a configuration never rewinds that processing state.
