# Settings

The settings of a DrasiLib instance, of a query a program declares with
`QueryConfig`, of the configuration store, and of the Host SDK objects a
program passes to the builder. Each table gives the setting, its default and
what it does.

The developer guide teaches when to change them: the runtime limits in
[Own the runtime lifecycle](../../lib/docs/developer-guide/README.md#7-own-the-runtime-lifecycle),
query storage in [Make query state durable](../../lib/docs/developer-guide/README.md#10-make-query-state-durable),
and configuration in
[Save and restore an application](../../lib/docs/developer-guide/README.md#17-save-and-restore-an-application).
rustdoc has the full signatures.

## Contents

- [Builder settings](#builder-settings)
- [Instance settings](#instance-settings)
- [Lifecycle deadlines](#lifecycle-deadlines)
- [Query settings](#query-settings)
- [Configuration store](#configuration-store)
- [Host SDK settings](#host-sdk-settings)

## Builder settings

`DrasiLib::builder()` returns a `DrasiLibBuilder`; `build()` validates the
settings and returns a stopped instance. Each `with_*` call sets one setting
independently and the last call wins, except `with_components` and
`with_component_batch_factory`, which add, and `with_state_store`, which
adds or replaces the provider of one name.

| Builder method | Default | Meaning |
|---|---|---|
| `with_id` | `instance.id`, else `drasi-lib` | The instance ID, which scopes storage, logs and telemetry and selects the stored configuration. Keep it stable when the instance resumes saved state |
| `with_allow_external_component_ids` | `instance.allowExternalComponentIds`, else `false` | Accept caller-chosen component UUIDs and already constructed component objects. Fixed after `build` |
| `with_predictable_component_ids` | `false` | A new component without an `id` gets a predictable ID: a SHA-256 over the instance ID and the component's name, kind, state fingerprint and version, producers and bound stores, truncated to a UUID. Not stored; provides stable component IDs with a memory configuration store |
| `with_definition`, `with_definition_yaml`, `with_definition_file` | none | Seed the instance from a [graph definition](graph-definition.md). With a durable configuration store it seeds only when the store holds no configuration for the instance |
| `with_parameters` | none | The values of `${param:NAME}` for this run. Never stored. A value for an undeclared parameter refuses the start |
| `with_temporary_directory` | none | Where `temporary: true` stores get new subdirectories; DrasiLib removes what it created there at shutdown. Not stored. Required when the configuration has a temporary store or an isolation group |
| `with_provider_registry` | an empty registry | The provider factories the host offers for stores, secret stores and identity providers; read at every compile |
| `with_component_factories` | `FactoryRegistry::standard()` (the built-in kinds) | The component factories definitions and managed components use |
| `with_query_factory` | none | The query plugin's factory, which `add_continuous_model` with a `QueryConfig` needs |
| `with_configuration_store` | a private memory store | Where accepted configuration is kept; see [Configuration store](#configuration-store) |
| `with_management_resources` | `NoManagementResources` | The resolver of the resources managed definitions require (for example the Host SDK's `HostManagementResources`) |
| `with_isolation_host` | none | The host that runs the child instances of isolation groups. Without one, a definition that gives a component `isolation` is refused |
| `with_host_owner` | none | Declares a host that adds components of its own; names beginning `<owner>.` are reserved for it |
| `with_application_component` | none | The constructor of the `kind: drasi.<role>/application` component of that name |
| `with_components` | none | Adds a batch of components and connections, accepted at build |
| `with_component_batch_factory` | none | Adds components whose UUIDs DrasiLib allocates through a callback at build |
| `with_state_store` | none | Registers a state store by name: queries select it by `stateStore`, and it supplies a definition's `kind: drasi.state-store/application` store of that name |
| `with_default_state_store` | in-memory store | Registers a state store and makes it the store of queries without a `stateStore` |
| `with_priority_queue_capacity` | 10000 | The default input queue capacity of queries |
| `with_activation_timeout_ms` | `instance.activationTimeoutMs`, else 300000 | See [Lifecycle deadlines](#lifecycle-deadlines) |
| `with_startup_timeout_ms` | `instance.startupTimeoutMs`, else 600000 | |
| `with_shutdown_timeout_ms` | `instance.shutdownTimeoutMs`, else 60000 | |
| `with_construction_timeout_ms` | `instance.constructionTimeoutMs`, else 5000 | |
| `with_resource_construction_timeout_ms` | `instance.resourceConstructionTimeoutMs`, else 30000 | |
| `with_cleanup_timeout_ms` | `instance.cleanupTimeoutMs`, else 5000 | |
| `with_feedback_shutdown` | `instance.feedbackShutdown`, else `false` | A whole-graph stop first fences external admission and drains finite same-graph feedback (`SourceAdmission::feedback`) until the graph is idle |
| `with_telemetry` | `instance.telemetry`, else off | Trace and metric settings (`TelemetryOptions`, from `TelemetrySettings` or `TelemetryProfile`). Settings given here override the stored `telemetry` |
| `with_component_logging` | the process-wide default logging service | A host-composed component logging runtime. Without it, `build` installs the default subscriber, which fails if the process already has another global `tracing` subscriber |
| `with_query_test_control_by_name` | none | With the `test-support` feature: a deterministic clock and output frontier for one declared query; see [Test controls](test-controls.md) |

`build` refuses:

| Error | When |
|---|---|
| `DrasiError::InvalidConfig` | a persistent configuration store combined with builder components; an invalid definition or configuration (carrying the `DefinitionError`); invalid telemetry settings; two test controls for one query |
| `DrasiError::Validation` | a timeout of zero or one too large to represent; a default state store that names no registered store |
| `DrasiError::InvalidState` | the component logging runtime is closed, or the default logging service cannot be installed |

## Instance settings

An instance setting comes from, in order: the builder call; the stored
`instance` section of the [graph definition](graph-definition.md#instance-settings),
resolved with this run's values; the default. A builder call overrides the
stored value for this process only, and the stored value, and so an export,
stays as written.

| Builder method | Definition `instance` key | `DrasiLibConfig` key | Default |
|---|---|---|---|
| `with_id` | `id` | `id` | `drasi-lib` |
| `with_allow_external_component_ids` | `allowExternalComponentIds` | `allowExternalComponentIds` | `false` |
| `with_priority_queue_capacity` | — | `priorityQueueCapacity` | 10000 |
| `with_activation_timeout_ms` | `activationTimeoutMs` | `activationTimeoutMs` | 300000 |
| `with_startup_timeout_ms` | `startupTimeoutMs` | `startupTimeoutMs` | 600000 |
| `with_shutdown_timeout_ms` | `shutdownTimeoutMs` | `shutdownTimeoutMs` | 60000 |
| `with_construction_timeout_ms` | `constructionTimeoutMs` | `constructionTimeoutMs` | 5000 |
| `with_resource_construction_timeout_ms` | `resourceConstructionTimeoutMs` | `resourceConstructionTimeoutMs` | 30000 |
| `with_cleanup_timeout_ms` | `cleanupTimeoutMs` | `cleanupTimeoutMs` | 5000 |
| `with_feedback_shutdown` | `feedbackShutdown` | `feedbackShutdown` | `false` |
| `with_telemetry` | `telemetry` | — | off |

`DrasiLibConfig` is the instance's effective configuration as
`DrasiLib::current_config` returns it, with its continuous models under
`continuousModels`. Its keys are camelCase and unknown keys are refused. The
definition's `telemetry` keys are in
[Instance settings](graph-definition.md#instance-settings) of the definition
reference.

## Lifecycle deadlines

| Setting | Bounds |
|---|---|
| `activationTimeoutMs` | One component's activation: its input binding, start and output binding |
| `startupTimeoutMs` | The whole `start()`, including reconciling managed configuration |
| `shutdownTimeoutMs` | The whole `stop()` or `shutdown()` |
| `constructionTimeoutMs` | Resolving a component's configuration and constructing and initializing it, or applying an accepted update |
| `resourceConstructionTimeoutMs` | Constructing one resource |
| `cleanupTimeoutMs` | One owner's cleanup, separately from the whole shutdown |

A timeout of zero, or one too large to represent, fails `build`. Each
lifecycle deadline covers the whole operation, from waiting for the lifecycle
lock to the last phase. It bounds asynchronous work that yields; it cannot
interrupt code that never returns to the runtime. When it expires, the error
names the operation, the phase and the budget, and unfinished work stays
owned so that the cleanup can be retried. An accepted start can still finish
after its caller has stopped waiting. An expired activation deadline is
reported as described in [Errors and refusals](errors.md#activation-timeout).

The queue capacities bound the queues DrasiLib creates. Plugins have queues
of their own, so these settings do not bound the process's memory.

## Query settings

`Query::cypher(name)` or `Query::gql(name)` starts a query configuration, and
`build()` returns the `QueryConfig` that `DrasiLib::add_continuous_model`
declares. The same fields appear in YAML and JSON with camelCase keys;
unknown keys are refused. A query in a graph definition is instead a
`drasi.continuous-model/query` continuous model whose `config` is the query plugin's
own settings; see the
[query plugin's README](../../components/continuous-models/query/README.md).

| Builder method | `QueryConfig` key | Default | Meaning |
|---|---|---|---|
| `Query::cypher`, `Query::gql` | `name`, `queryLanguage` | `cypher` | The query's name and language. GQL is ISO graph query language, not GraphQL |
| `with_id` | `id` | assigned by DrasiLib | A caller-chosen UUID; needs `allowExternalComponentIds` |
| `query` | `query` | required | The query text |
| `with_input_by_name`, `with_input_by_id` | `inputs` | none | An upstream component's primary output. The order of the inputs is their rank when event times are equal |
| `with_input_port_by_name`, `with_input_port_by_id` | `inputs[].port` | the primary output | A named output port of the upstream component |
| `with_input_pipeline_by_name`, `with_input_pipeline_by_id` | `inputs[].pipeline` | none | The query middleware applied to this input, in order |
| `with_input` | `inputs[]` | — | A complete input: `component`, `port`, `nodes` and `relations` labels, `pipeline` and `enableBootstrap` |
| `with_middleware` | `middleware` | none | A middleware definition that input pipelines name |
| `with_joins` | `joins` | none | Synthetic relationships derived from equal property values |
| `with_result_label` | `result.label` | `Result` | The label of published result nodes |
| `auto_start` | `autoStart` | `true` | Start with the instance, once the query is created and its dependencies are ready |
| `enable_bootstrap` | `enableBootstrap` | `true` | Load initial data before live changes; an input's own `enableBootstrap` can turn it off for that input |
| `with_bootstrap_provider` | `bootstrapProvider` | none | Load initial data only from this local bootstrap provider, never from the inputs. Requires enabled bootstrap |
| `with_priority_queue_capacity` | `priorityQueueCapacity` | the instance default | The capacity of the input queue, shared by all inputs and the query's scheduled work |
| `with_state_store` | `stateStore` | the instance default, else in-memory | A named state store (`"rocks"`) or inline `StateStoreSpec` (`{kind: memory, enableArchive: true}`); this `memory` tag is not a factory kind |
| `with_recovery_policy` | `recoveryPolicy` | `strict` | What a persistent query does when its saved progress cannot be honored |
| `with_outbox_capacity` | `outboxCapacity` | 1000 | Recent result changes kept for replay; at least 1 |
| `with_bootstrap_timeout_ms` | `bootstrapTimeoutMs` | 300000 | Not read by DrasiLib |

An input written as a plain string names a component, even when the string
looks like a UUID; `{"id": "UUID"}` refers to one by UUID.

| `recoveryPolicy` | When saved progress cannot be honored |
|---|---|
| `strict` | Startup fails and the saved state is kept |
| `autoReset` | The query clears its state and bootstraps again, where its inputs support it |

A reaction has no recovery policy of its own: a reaction with a snapshot input
receives its inputs' current contents at every start, including after a query
reset.

Within one input, changes keep the order the producer admitted them in.
Across inputs, the query takes the earliest available change by event time,
then by input rank, then by sequence. It does not wait for a quiet input, and
it never moves a change ahead of one it has already processed. Reordering the
inputs changes the query's configuration, so saved state for the old order is
not reused.

## Configuration store

The configuration store keeps the instance's accepted configuration, the IDs
DrasiLib allocated and the journal of configuration changes. Set it with
`with_configuration_store`.

| Store | Provides | Effect |
|---|---|---|
| The default: a private memory store DrasiLib creates | nothing | Configuration lasts for the process. Every start seeds from the builder's definition. Components keep data on a persistent store only with stable IDs: predictable component IDs, or an `id` in the definition |
| `drasi_config_store_redb::RedbConfigurationStore` | `configurationPersistence` (and so `stableComponentIds`) | Configuration, allocated IDs and change history survive a restart. Every component must be reconstructible from its stored configuration, so `build` refuses builder components and preconstructed objects |

`RedbConfigurationStore::new(path, key)` opens or creates an encrypted store
at `path` with a 32-byte key; `new_with_options(path, key, options)` also
takes `ConfigurationStoreOptions`, whose `receipt_batch_capacity` is the
number of request IDs per receipt batch (`None` keeps every receipt). See
[Managed configuration](managed-configuration.md) and
[Choose memory or durable configuration](../../lib/docs/developer-guide/README.md#choose-memory-or-durable-configuration).

## Host SDK settings

A program that loads plugins builds these Host SDK objects and passes them to
the builder.

**Plugin loading** (`drasi_host_sdk::loader`):

| Setting | Default | Meaning |
|---|---|---|
| `PluginLoaderConfig::plugin_dir` | required | The directory scanned for plugin libraries |
| `PluginLoaderConfig::file_patterns` | `default_plugin_file_patterns()`: `libdrasi_*`, `drasi_*` | The file globs loaded; a narrower list loads a subset |

A library that does not export the plugin ABI this host implements is refused;
see [Plugin load refusals](errors.md#plugin-load-refusals).

**Managed resources** (`drasi_host_sdk::management::HostManagementResources`,
passed with `with_management_resources`):

| Method | Meaning |
|---|---|
| `new(&registry, middleware)` | Resources for the factories and providers a `PluginRegistry` holds |
| `with_storage_root(path)` | Where file-backed state stores keep data: `<root>/<instance name>` for a host instance and `<root>/<instance>/<graph>/<resource>` for a graph-owned store |
| `with_provider_instance(name, selector)` | Constructs a named host instance of a registered provider now (async; returns a `Result`). Its configuration may use `env:NAME` and `env-json:NAME`, and, unless it is a secret store, secret stores registered earlier |
| `with_application_provider(name, provider)` | Registers a state store, secret store or identity provider object the program built, for a definition entry declared `kind: drasi.<role>/application` |
| `with_state_store(name, provider)` | Registers a state store for durable QoS journal entries |
| `with_versioned_state_store(name, implementation, version, provider)` | As above, with the implementation identity and configuration version an entry may pin |

Registered state stores, secret stores and identity providers share one
namespace of names; `environment` is reserved.

The RocksDB state store keeps an owner whose instance and query identifiers
together are too long for a directory name in a fixed-length hashed
directory, so names never need shortening to fit the file system.

**Provider factories for definitions.** `definition_registry()` on the Host
SDK's `drasi_host_sdk::plugins::ProviderRegistry` returns the
`drasi_lib::definition::ProviderRegistry` to pass to `with_provider_registry`.

**Secrets resolved by the program.**
`drasi_host_sdk::management::HostConfigurationResolver::new()` with
`with_secret(name, value)` adds local secrets to a resolver the program binds
itself.
