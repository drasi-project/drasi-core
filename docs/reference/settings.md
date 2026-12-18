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
independently and the last call wins, whatever the order of the other calls,
except these, which add: `with_components` and
`with_component_batch_factory` add to the instance; `with_source`,
`with_continuous_model` and `with_reaction` add entries to the graph
definition; `with_state_store`, `with_application_component` and
`with_host_owner` add or replace the one of their name.
`with_plugins` fills the settings of `with_component_factories`,
`with_provider_registry`, `with_management_resources` and
`with_query_factory`, each only where its own method is not called.

| Builder method | Default | Meaning |
|---|---|---|
| `with_id` | `instance.id`, else `drasi-lib` | The instance ID, which scopes storage, logs and telemetry and selects the stored configuration. Keep it stable when the instance resumes saved state |
| `with_allow_external_component_ids` | `instance.allowExternalComponentIds`, else `false` | Accept caller-chosen component UUIDs and already constructed component objects. Fixed after `build` |
| `with_predictable_component_ids` | `false` | A new component without an `id` gets a predictable ID: a domain-separated SHA-256, truncated to a UUID, over the instance ID, the component's name and kind, its state fingerprint and fingerprint version, its producers' IDs (feedback and control connections left out) and the name and kind of each store it is bound to. Existing components keep their stored IDs. Not stored; provides `stableComponentIds` with a memory configuration store |
| `with_definition`, `with_definition_yaml`, `with_definition_file` | none | Seed the instance from a [graph definition](graph-definition.md). With a durable configuration store it seeds only when the store holds no configuration for the instance |
| `with_source`, `with_continuous_model`, `with_reaction` | none | Add one entry of that role section, by name, to the definition the instance is seeded from (or make one): a plugin's generated settings struct, an `Entry` or a `ComponentEntry`. Compiled, stored and exported like a written entry, and refused with the rest of the definition |
| `with_parameters` | none | The values of `${param:NAME}` for this run. Never stored. A value for an undeclared parameter refuses the start |
| `with_temporary_directory` | none | Where `temporary: true` stores get new subdirectories; DrasiLib removes what it created there at shutdown. Not stored. Required when the configuration has a temporary store or an isolation group |
| `with_provider_registry` | an empty registry | The provider factories the host offers for stores, secret stores and identity providers; read at every compile |
| `with_component_factories` | `FactoryRegistry::standard()` (the built-in kinds) | The component factories definitions and managed components use |
| `with_query_factory` | none | The query plugin's factory, which `add_continuous_model` with a `QueryConfig` needs |
| `with_plugins` | none | A `PluginSet` (the Host SDK's `PluginRegistry`) that supplies the component factories, provider registry, management resources and, with the factories, the query factory, each only where its own method is not called. A failure to derive them is returned by `build` |
| `with_configuration_store` | a private memory store | Where accepted configuration is kept; see [Configuration store](#configuration-store) |
| `with_management_resources` | `NoManagementResources` | The resolver of the resources managed definitions require (for example the Host SDK's `HostManagementResources`) |
| `with_isolation_host` | none | The host that runs the child instances of isolation groups. Without one, a definition that gives a component `isolation` is refused |
| `with_host_owner` | none | Declares a host that adds components of its own (`DrasiLib::apply_host_change`); names beginning `<owner>.` are reserved for it |
| `with_application_component` | none | The constructor of the `kind: drasi.<role>/application` component of that name, called whenever DrasiLib creates or recreates it |
| `with_components` | none | Adds a batch of components and connections, accepted at build |
| `with_component_batch_factory` | none | Adds components whose UUIDs DrasiLib allocates through a callback at build |
| `with_state_store` | none | Registers a state store by name: queries select it by `stateStore`, and it supplies a definition's `kind: drasi.state-store/application` store of that name |
| `with_default_state_store` | in-memory storage | Registers a state store and makes it the store of queries without a `stateStore`; a later call replaces the default |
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
| `with_continuous_model_test_control_by_name` | none | With the `test-support` feature: a deterministic clock and output frontier for one continuous model with scheduled work, named before it exists; see [Test controls](test-controls.md) |

`build` refuses:

| Error | When |
|---|---|
| `DrasiError::InvalidConfig` | a persistent configuration store combined with `with_components` or `with_component_batch_factory` ("persistent instances restore authoritative definitions; …"); an invalid definition ("invalid graph definition: …", carrying the `DefinitionError`); a configuration the start check refuses; a timeout of zero or one too large to represent ("… must be positive and representable"); invalid telemetry settings ("invalid telemetry settings", "invalid instance.telemetry: …"); two test controls for one continuous model ("duplicate test control for continuous model '…'"); a query factory (`with_query_factory`) or application component factory the factory registry refuses ("invalid graph topology: …", such as "… configured and managed query factories disagree on an implementation identity" or "… duplicate component implementation"), carrying the registry's `GraphError` as the cause |
| `DrasiError::Validation` | a default state store that names no registered store |
| `DrasiError::InvalidState` | the component logging runtime is closed ("component logging is closed"), or the default logging service cannot be installed ("automatic component logging failed") |

Opening the configuration store or accepting the builder's components can
also fail; see [Start refusals](errors.md#start-refusals).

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
`continuousModels`: a Continuous Query declared with `QueryConfig` in that
form, and every other continuous model as the entry a definition writes for
it. A continuous model with no definition entry (an object the program
supplied, or a host's own component) is left out, and one whose entry cannot
be written, such as one whose kind is not registered, makes
`current_config` fail with `DrasiError::InvalidConfig`. Its keys are
camelCase and unknown keys are refused. It has no `telemetry` key; the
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

A timeout of zero, or one too large to represent, fails `build` with
`DrasiError::InvalidConfig` ("activationTimeoutMs must be positive and
representable", for example). Each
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
| `with_state_store` | `stateStore` | the instance default, else in-memory | A named state store (`"rocks"`) or inline `StateStoreSpec`, whose one kind is the memory store's (`{kind: drasi.state-store/memory, enableArchive: true}`); any other inline kind, `kind: memory` included, is refused |
| `with_recovery_policy` | `recoveryPolicy` | `strict` | What a persistent query does when its saved progress cannot be honored |
| `with_outbox_capacity` | `outboxCapacity` | 1000 | Recent result changes kept for replay; a value outside 1 to 1000000 is clamped to that range |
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
| `drasi_config_store_redb::RedbConfigurationStore` | `configurationPersistence` (and so `stableComponentIds`) | Configuration, allocated IDs and change history survive a restart. Every component must be reconstructible from its stored configuration, so `build` refuses `with_components` and `with_component_batch_factory` |

`RedbConfigurationStore::new(path, key)` opens or creates an encrypted store
at `path` with a 32-byte key; `new_with_options(path, key, options)` also
takes `ConfigurationStoreOptions`, whose `receipt_batch_capacity` is the
number of request IDs per receipt batch (`None`, the default, keeps every
receipt). Opening refuses a database in a format other than 9 or 10 and a
key that does not open it. See
[Managed configuration](managed-configuration.md) and
[Choose memory or durable configuration](../../lib/docs/developer-guide/README.md#choose-memory-or-durable-configuration).

## Host SDK settings

A program that loads plugins builds these Host SDK objects and passes them to
the builder.

**Plugin loading** (`drasi_host_sdk::loader`):

| Setting | Default | Meaning |
|---|---|---|
| `PluginLoaderConfig::plugin_dir` | required | The directory scanned for plugin libraries. A missing directory loads nothing and logs a warning |
| `PluginLoaderConfig::file_patterns` | required; `default_plugin_file_patterns()` gives `libdrasi_*` and `drasi_*` | The file globs loaded; a narrower list loads a subset |

`PluginLoader::load_all` loads one shared library per plugin and returns a
`PluginLoadBatch`: the plugins that loaded, and each file that did not, with
its message. A library that does not export the plugin ABI this host
implements is refused; see
[Plugin load refusals](errors.md#plugin-load-refusals).

**Managed resources** (`drasi_host_sdk::management::HostManagementResources`,
passed with `with_management_resources`):

| Method | Meaning |
|---|---|
| `new(&registry, middleware)` | Resources for the factories and providers a `PluginRegistry` holds; returns a `Result` |
| `with_storage_root(path)` | Where file-backed state stores keep data: `<root>/<instance name>` for a host instance and `<root>/<instance>/<graph>/<resource>` for a graph-owned store |
| `with_provider_instance(name, selector)` | Constructs a named host instance of a registered provider now (async; returns a `Result`). Its configuration may use `env:NAME` and `env-json:NAME`, and, unless it is a secret store, secret stores registered earlier |
| `with_application_provider(name, provider)` | Registers a state store, secret store or identity provider object the program built (`ApplicationProvider`), for a definition entry declared `kind: drasi.<role>/application`; returns a `Result` |
| `with_state_store(name, provider)` | Registers a state store for durable QoS journal entries; returns a `Result` |
| `with_versioned_state_store(name, implementation, configuration_version, provider)` | As above, with the implementation identity and configuration version an entry may pin; an unversioned registration cannot satisfy a pinned entry |

Registered state stores, secret stores and identity providers share one
namespace of names, and a second registration of a name is refused;
`environment` is reserved.

The RocksDB state store keeps each owner in a directory named by its
storage identifier, and an identifier longer than 255 bytes in a directory
named by its SHA-256 hash, so names never need shortening to fit the file
system.

**Provider factories for definitions.** `definition_registry()` on the Host
SDK's `drasi_host_sdk::plugins::ProviderRegistry` returns the
`drasi_lib::definition::ProviderRegistry` to pass to `with_provider_registry`.

**Secrets resolved by the program.**
`drasi_host_sdk::management::HostConfigurationResolver::new()` with
`with_secret(name, value)` adds local secrets to a resolver the program binds
itself.
