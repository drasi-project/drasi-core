# API entry points

The Rust API of each drasi-core crate is documented in its rustdoc. This page
says where to start reading for each crate and lists the main entry types, the
`DrasiLib` methods by family, and the types a reaction reads results with. The
[developer guide](../../lib/docs/developer-guide/README.md) teaches the API in
order; [Appendix B](../../lib/docs/developer-guide/README.md#appendix-b-api-and-example-navigation)
maps its chapters to the examples.

## Opening the rustdoc

From the repository root:

```bash
cargo doc --locked --no-deps -p drasi-lib --open
```

Replace `drasi-lib` with the package name from the table below. Add
`--features <feature>` to document items behind a feature, for example
`--features otel-context`.

## Crates

| Package | Import as | Start at | Main entry types |
|---|---|---|---|
| `drasi-lib` | `drasi_lib` | The crate page's "Choosing an interface" table | `DrasiLib`, `DrasiLibBuilder`, `Query`, `DrasiError`; `graph` (`ComponentHandle`, `FactoryRegistry`, `ConstructedComponent`, `QueryChangeCodec`); `application` (`ApplicationSource`, `ApplicationReaction`, `ApplicationContext`); `definition` (`GraphDefinition`, `GraphDefinitionExt`); `management`; `observability` (`TelemetryOptions`, `TelemetrySettings`, `LogMessage`); `state_stores` (`StateStoreRef`) |
| `drasi-contracts` | `drasi_contracts` | The crate root's re-exports | `ComponentId`, `ComponentName`, `ChangeEnvelope`, `GraphChangeCodec`, `QueryChangeCodec`, `QueryResult`, `ResultDiff`, `FailureKind`, `ConfigurationRefusal`; `definition::GraphDefinition`; `telemetry` (the span and metric catalogue) |
| `drasi-plugin-sdk` | `drasi_plugin_sdk` | The crate page, then `prelude` | `PluginDefinition`, `Factory`, `FactoryMetadata`, `Capabilities`, `HostServices`, `ServiceBindings`, `PluginComponent`, `PluginSource`, `PluginContinuousModel`, `PluginReaction`, `PluginService`, `BootstrapFactory`, `ProviderFactory`, `config::Schema`, `export_plugin!` |
| `drasi-host-sdk` | `drasi_host_sdk` | The crate page's "Loading plugins" section | `PluginLoader`, `PluginLoaderConfig`, `PluginRegistry`, `plugins::PluginLibrary`, `management::HostManagementResources`, `PluginLifecycleManager`, `HostError` |
| `drasi-core-types` | `drasi_core_types` (in a plugin, `drasi_plugin_sdk::types`) | The crate page | `ComponentId`, `ComponentName`; `models` (`Element`, `ElementValue`, `SourceChange`); `evaluation::VariableValue`; `interface` (`ElementIndex`, `ResultIndex`); `schema` |
| `drasi-plugin-abi` | `drasi_plugin_abi` | The [plugin ABI guide](../../components/plugin-abi/README.md) | The C tables; see [Plugin interface](plugin-interface.md) |

The same type has one definition: `drasi_lib::graph::ComponentId` and
`drasi_contracts::ComponentId` are the same type, defined in
`drasi-core-types`.

## Crate features

| Package | Feature | Adds |
|---|---|---|
| `drasi-lib` | `otel-context` | `OpenTelemetryContextAdapter`, `OpenTelemetrySpanProcessor` and `TelemetrySampler`; see [Telemetry](telemetry.md#trace-context) |
| `drasi-lib` | `test-support` | Per-query clocks and output frontiers; see [Test controls](test-controls.md) |
| `drasi-contracts` | `otel-context`, `test-support` | The same, on the shared types |
| `drasi-contracts` | `schema` | `schemars::JsonSchema` for the shared configuration types |
| `drasi-plugin-sdk` | `otel-context`, `test-support` | The same, for plugins; `test-support` adds the plugin test helpers |
| `drasi-plugin-sdk` | `indexes` | Index provider factories (statically linked only) |
| `drasi-host-sdk` | `registry` | Resolving, downloading and verifying plugins in OCI registries |
| `drasi-host-sdk` | `fetcher` | Fetching plugin files from `file://` and HTTP(S) locations |
| `drasi-host-sdk` | `watcher` | Event-driven directory watching for `PluginWatcher` (it polls without it) |
| `drasi-host-sdk` | `otel-context`, `test-support` | The same, through drasi-lib and the plugin SDK |
| `drasi-core-types` | `openapi` | OpenAPI schemas of the value types |

No feature is on by default.

## `DrasiLib` methods

Component methods come in pairs. A `*_by_name(&ComponentName)` method selects
a component by its exact current name; a `*_by_id(&ComponentId)` method selects
its UUID. A name that looks like a UUID is still a name. The name is resolved
once, when the operation is admitted, so a later rename does not retarget it.

| Family | Methods |
|---|---|
| Lifecycle | `start`, `stop`, `shutdown`, `shutdown_with_outcome`, `is_running` |
| Add and remove | `add_components`, `add_component`, `add_continuous_model`, `add_continuous_model_with_handle`, `supply_application_component`, `register_query_factory`; `remove_source_by_*`, `remove_continuous_model_by_*`, `remove_reaction_by_*`, `rename_component_by_id` |
| Start and stop one component | `start_source_by_*`, `stop_source_by_*`, `start_continuous_model_by_*`, `stop_continuous_model_by_*`, `start_reaction_by_*`, `stop_reaction_by_*` |
| Update | `update_continuous_model_by_*` |
| Managed configuration | `apply_definition`, `preview_definition`, `export_definition`, `normalize_definition`, `definition_schema`, `desired_configuration`, `apply_desired_state`, `apply_configuration`, `create_managed_component`, `create_managed_components`, `reconcile_desired_state`, `management_status`, `apply_host_change`, configuration snapshots; see [Managed configuration](managed-configuration.md) |
| Inspect | `list_sources`, `list_continuous_models`, `list_reactions`; `get_*_status_by_*`, `get_*_info_by_*`, `get_continuous_model_config_by_*`, `get_source_schema_by_*`, `graph_schema`; `component_by_name`, `component_by_id` (a `ComponentHandle`); `current_config` |
| Dependencies | `graph` (a serializable `GraphSnapshot`), `get_dependents_by_*`, `get_dependencies_by_*`, `can_remove_component_by_*` |
| Events | `subscribe_source_events_by_*`, `subscribe_continuous_model_events_by_*`, `subscribe_reaction_events_by_*` (recent history and a live receiver), `subscribe_all_component_events`, `get_*_events_by_*`, `all_events` |
| Logs | `subscribe_source_logs_by_*`, `subscribe_continuous_model_logs_by_*`, `subscribe_reaction_logs_by_*`, `subscribe_component_logs_by_*`; see [Telemetry](telemetry.md#logs) |
| Metrics | `get_continuous_model_output_metrics_by_*`, `continuous_model_progress_metrics`, `telemetry`; see [Telemetry](telemetry.md#metric-snapshots) |

A `GraphSnapshot` links its nodes with `RelationshipKind` pairs: `Owns` and
`OwnedBy` (the instance and each component), `Feeds` and `SubscribesTo`,
`Bootstraps` and `BootstrappedBy`, `Authenticates` and `AuthenticatedBy`.

Fallible methods return `drasi_lib::Result`; its `DrasiError` and typed causes are
in [Errors and refusals](errors.md#error-types). Query results are not read
from `DrasiLib`: they leave only through a reaction.

### `ComponentStatus`

| Status | Meaning |
|---|---|
| `Added` | Registered in the graph and not yet started |
| `Starting` | Starting |
| `Running` | Running |
| `Stopping` | Stopping |
| `Stopped` | Stopped, or its creation failure was acknowledged by a stop |
| `Removed` | Removed from the graph |
| `Reconfiguring` | Paused for an update, or replaced by a new generation |
| `Error` | Failed; the component's events say why |

Stopping a component in `Error` runs its cleanup and acknowledges the failure;
its configuration and saved state are kept. A construction failure that cannot
be retried stays in `Error` until the component is updated or removed.
Stopping a component that is already stopped returns an error.

### `ComponentEvent`

| Field | Meaning |
|---|---|
| `component_id` | The component's UUID |
| `role` | `ComponentRole`: `Source`, `ContinuousModel`, `Reaction`, `Service` or `BootstrapProvider` |
| `kind` | The implementation kind (`<publisher>.<role>/<name>`), absent for a component constructed without a factory |
| `status` | The new `ComponentStatus` |
| `timestamp` | When the graph published the change |
| `message` | A description, such as a failure message |

Inspection and graph nodes report the same role and kind. Runtime snapshots
use `kind`, not per-role type fields. A Continuous Query is a continuous
model whose descriptor has `continuous_query: true`
(`with_continuous_query`, `is_continuous_query()`); it is not another role.
Log subscription takes `ComponentRole`, so query logs use `ContinuousModel`.

## Query results

A reaction receives a query's output as `ChangeEnvelope`s.
`QueryChangeCodec::to_query_result(&envelope)` decodes one into a `QueryResult`;
the [application reaction](application-components.md#application-reaction)
shows a handler.

| `QueryResult` field | Meaning |
|---|---|
| `query_id` | The query's UUID |
| `query_name` | The query's current name, when the host attaches it |
| `input_alias` | The input's configured route name, if any |
| `sequence` | The per-query sequence number of this emission |
| `timestamp` | When the result was produced |
| `results` | The row changes, a `Vec<ResultDiff>` |
| `metadata` | Additional named values |
| `profiling` | Optional profiling metadata |

| `ResultDiff` | Fields | Serialized `type` |
|---|---|---|
| `Add` | `data`, `row_signature` | `ADD` |
| `Delete` | `data`, `row_signature` | `DELETE` |
| `Update` | `data` (the row after), `before`, `after`, `grouping_keys` (optional), `row_signature` | `UPDATE` |
| `Aggregation` | `before` (optional), `after`, `row_signature` | `aggregation` |
| `Noop` | — | `noop` |

`row_signature` is the row's identity: the binding hash of a row, or the
grouping-key hash of an aggregation. Match rows by it rather than by comparing
JSON.
