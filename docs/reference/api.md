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
| `drasi-lib` | `drasi_lib` | The crate page's "Choosing an interface" table | `DrasiLib`, `DrasiLibBuilder`, `Query`, `DrasiError`; `graph` (`ComponentHandle`, `FactoryRegistry`, `ConstructedComponent`, `QueryChangeCodec`); `application` (`ApplicationSource`, `ApplicationReaction`, `ApplicationContext`); `definition` (`GraphDefinition`, `GraphDefinitionExt`); `management`; `observability` (`TelemetryOptions`, `TelemetrySettings`, `LogMessage`); `query_results` (`QueryResult`, `ResultDiff`); `state_stores` (`StateStoreRef`) |
| `drasi-contracts` | `drasi_contracts` | The crate root's re-exports | `ComponentId`, `ComponentName`, `ChangeEnvelope`, `GraphChangeCodec`, `QueryChangeCodec`, `FailureKind`, `ConfigurationRefusal`; `graph::exchange` (`QueryResult`, `ResultDiff`); `definition::GraphDefinition`; `telemetry` (the span and metric catalogue) |
| `drasi-plugin-sdk` | `drasi_plugin_sdk` | The crate page, then `prelude` | `PluginDefinition`, `Factory`, `FactoryMetadata`, `Capabilities`, `HostServices`, `ServiceBindings`, `PluginComponent`, `PluginSource`, `PluginContinuousModel`, `PluginReaction`, `PluginService`, `BootstrapFactory`, `PairedBootstrapFactory`, `BootstrapFactoryEntry`, `ProviderFactory`, `config::Schema`, `export_plugin!` |
| `drasi-host-sdk` | `drasi_host_sdk` | The crate page's "Loading plugins" section | `PluginLoader`, `PluginLoaderConfig`, `PluginRegistry`, `plugins::PluginLibrary`, `management::HostManagementResources`, `PluginLifecycleManager`, `HostError` |
| `drasi-core-types` | `drasi_core_types` (in a plugin, `drasi_plugin_sdk::types`) | The crate page | `ComponentId`, `ComponentName`; `models` (`Element`, `ElementValue`, `SourceChange`); `evaluation::variable_value::VariableValue`; `interface` (`ElementIndex`, `ResultIndex`); `schema` |
| `drasi-plugin-abi` | `drasi_plugin_abi` | The [plugin ABI guide](../../components/plugin-abi/README.md) | The C tables; see [Plugin interface](plugin-interface.md) |
| `drasi-bridge` | `drasi_bridge` | The crate page, then its [README](../../components/bridge/README.md) | `built_in()`, the definition a host registers with `PluginLibrary::from_definition`; `BRIDGE_SOURCE_KIND`, `BRIDGE_REACTION_KIND`; `BridgeConfig`; `BridgeControl`, `BridgeEndpointControl`. DrasiLib's built-in bridge, not a plugin ([plugin catalogue](plugins.md#built-in-bridge)) |
| `drasi-http-delivery-receiver` | `drasi_http_delivery_receiver` | The crate page, then its [README](../../components/http-delivery-receiver/README.md) | `HttpDeliveryEndpoint` (`new`, `router`, `shutdown`), `DELIVERY_PATH`: the reference receiver of `drasi.reaction/http-delivery`, which an application hosts beside a DrasiLib `DeliveryRunner`. Not a plugin, and no plugin depends on it |

The same type has one definition: `drasi_lib::graph::ComponentId` and
`drasi_contracts::ComponentId` are the same type, defined in
`drasi-core-types`.

`drasi_lib::graph` also exports the functions that plan a configuration
change from fingerprints: `change_class`, `plan_for_change`, `state_rebuild`,
`takes_starting_state`, `specification_fingerprints` and
`specification_fallback` for a component
([capabilities](capabilities.md#fingerprints-and-change-marks)), and
`resource_update_plan` and `stored_configuration` for a state store, secret
store or identity provider entry
([managed configuration](managed-configuration.md#resource-dependencies)).

## Crate features

| Package | Feature | Adds |
|---|---|---|
| `drasi-lib` | `otel-context` | `OpenTelemetryContextAdapter`, `OpenTelemetrySpanProcessor` and `TelemetrySampler` in `observability`; see [Telemetry](telemetry.md#trace-context) |
| `drasi-lib` | `test-support` | Per-continuous-model clocks and output frontiers (`test_support`); hook contexts for tests that drive a component directly (`test_support::lifecycle_contexts`), a producer's current results in an application reaction (`results`) and a record of the controller's reconciliation steps (`reconciliation`); direct output reads (`DrasiLib::output_catalogue`); see [Test controls](test-controls.md) |
| `drasi-contracts` | `otel-context` | The same OpenTelemetry types, in `telemetry` |
| `drasi-contracts` | `test-support` | Codec helpers for tests (`GraphChangeCodec::encode_futures_due_with_metadata`, `QueryChangeCodec::snapshot_row_projections`) |
| `drasi-contracts` | `schema` | `schemars::JsonSchema` for the graph definition types |
| `drasi-plugin-sdk` | `otel-context` | The same OpenTelemetry types, in `telemetry` |
| `drasi-plugin-sdk` | `test-support` | The conformance kits for every role, their Host service doubles (`TestHost`) and test helpers (`testing`, with loopback ports and TLS certificates in `testing::network`; see [Test a plugin](plugin-interface.md#test-a-plugin)), and an in-memory continuous model state (`continuous_model::MemoryState`, `MemoryTransaction`) |
| `drasi-plugin-sdk` | `state-stores` | `StateStoreFactory` and `StateStoreRequest`, for in-process state store factories (statically linked only); with `test-support`, the state store kit (`testing::StateStoreConformance`) |
| `drasi-host-sdk` | `registry` | Resolving, downloading and verifying plugins in OCI registries |
| `drasi-host-sdk` | `fetcher` | Fetching plugin files from `file://` and HTTP(S) locations |
| `drasi-host-sdk` | `watcher` | Nothing: `PluginWatcher` always polls the directory (`PluginWatcher::prepare_owned_polling`) |
| `drasi-host-sdk` | `otel-context`, `test-support` | The same, through drasi-lib and the plugin SDK. `test-support` also adds `plugins::conformance::LoadedTarget`, which runs the source and reaction kits against a built dynamic library ([Test a plugin](plugin-interface.md#linked-and-loaded-runs)) |
| `drasi-core-types` | `openapi` | OpenAPI schemas of `ComponentId` and `ComponentName` (`utoipa::ToSchema`) |

No feature is on by default.

## `DrasiLib` methods

Most component methods come in pairs. A `*_by_name(&ComponentName)` method
selects a component by its exact current name; a `*_by_id(&ComponentId)`
method selects its UUID. A name that looks like a UUID is still a name. The
name is resolved once, when the operation is admitted, so a later rename does
not retarget it. `rename_component_by_id` and `remove_component` take only a
UUID.

| Family | Methods |
|---|---|
| Lifecycle | `builder`, `start`, `stop`, `shutdown`, `shutdown_with_outcome`, `is_running` |
| Add and remove | `add_components`, `add_component`, `create_component`, `create_components`, `add_continuous_model`, `add_continuous_model_with_handle`, `add_continuous_model_object`, `add_continuous_model_object_with_handle`, `supply_application_component`, `register_component_factory`, `register_query_factory`; `remove_component`, `remove_source_by_*`, `remove_continuous_model_by_*`, `remove_reaction_by_*`, `rename_component_by_id` |
| Start and stop one component | `start_source_by_*`, `stop_source_by_*`, `start_continuous_model_by_*`, `stop_continuous_model_by_*`, `start_reaction_by_*`, `stop_reaction_by_*` |
| Update | `update_continuous_model_by_*` |
| Managed configuration | `apply_definition`, `preview_definition`, `make_values_permanent`, `export_definition`, `normalize_definition`, `definition_schema`, `desired_configuration`, `apply_desired_state`, `apply_configuration`, `apply_operations`, `create_managed_component`, `create_managed_components`, `reconcile_desired_state`, `management_status`, `apply_host_change`, `seed_outcome`, `provider_registry`, `has_managed_configuration`, `configuration_is_persistent`; requests and history: `new_configuration_request_id`, `configuration_receipt`, `configuration_changes`; configuration snapshots: `snapshot_desired_configuration`, `list_configuration_snapshots`, `load_configuration_snapshot`, `restore_configuration_snapshot`, `delete_configuration_snapshot`; orphan pruning: `pruning_status`, `pruning_updates`; see [Managed configuration](managed-configuration.md) |
| Inspect | `list_sources`, `list_continuous_models`, `list_reactions`; `get_*_status_by_*`, `get_*_info_by_*`, `get_continuous_model_config_by_*`, `get_source_schema_by_*`, `graph_schema`; `component_by_name`, `component_by_id` (a `ComponentHandle`); `current_config`, `config`, `snapshot_configuration`, `snapshot_graph_configuration`; `component_graph` (a read-only `ComponentGraphView`); `allow_external_component_ids`, `query_factory_implementation` |
| Graph and dependencies | `graph_control` (a `GraphControl`), `pipeline` (a `PipelineBuilder`), `inspect_graph`, `inspect_inventory`, `graph_info`; `graph` (a serializable `GraphSnapshot`), `get_dependents_by_*`, `get_dependencies_by_*`, `can_remove_component_by_*` |
| Events | `subscribe_source_events_by_*`, `subscribe_continuous_model_events_by_*`, `subscribe_reaction_events_by_*` (recent history and a live receiver), `subscribe_all_component_events`; `get_*_events_by_*`, `all_source_events`, `all_continuous_model_events`, `all_reaction_events`, `all_events` (the retained events, oldest first). A `get_*_events_by_*` name or UUID that names no component of that role is `DrasiError::ComponentNotFound` |
| Logs | `subscribe_source_logs_by_*`, `subscribe_continuous_model_logs_by_*`, `subscribe_reaction_logs_by_*`, `subscribe_component_logs_by_*`, `log_registry`, `component_logging`; see [Telemetry](telemetry.md#logs) |
| Metrics | `get_continuous_model_output_metrics_by_*`, `continuous_model_progress_metrics`, `telemetry`; see [Telemetry](telemetry.md#metric-snapshots) |
| Tests (feature `test-support`) | `output_catalogue` (direct output reads) |

`can_remove_component_by_*` makes the check that `remove_component` and the
`remove_*_by_*` methods make, by the same rule: the components that read the
component are its dependents, except a query's own helpers and a host's own
component, which only loses that input. A dependent refuses the removal with
`DrasiError::Validation` ("Cannot remove '…': depended on by: …"). An unknown
name or UUID is `ComponentNotFound`, and a service or bootstrap provider,
which these methods do not remove, is `OperationFailed`.

A `GraphSnapshot` links its nodes with `RelationshipKind` pairs: `Owns` and
`OwnedBy` (the instance and each component), and `Feeds` and `SubscribesTo`
(the two ends of each data connection).

Fallible methods return `drasi_lib::Result`; its `DrasiError` and typed causes are
in [Errors and refusals](errors.md#error-types). Query results are not read
from `DrasiLib`: they leave only through a reaction, except that a test can
read outputs directly (`output_catalogue`).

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
| `query_name` | The query's current name, when a host with name authority attaches it; `to_query_result` leaves it `None` |
| `input_alias` | A configured presentation route, never a query identity; `to_query_result` leaves it `None` |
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
