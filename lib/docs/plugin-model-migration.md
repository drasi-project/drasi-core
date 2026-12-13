# Moving to the single plugin model

Drasi Core has one plugin model. Sources, bootstrap providers, transformers
(including the continuous query), reactions, secret stores, identity providers
and index providers are all plugins built with
[`drasi-plugin-sdk`](../../components/plugin-sdk/README.md) and registered
through the [Host SDK](../../components/host-sdk/README.md), linked statically or
loaded from shared libraries. The earlier ("legacy") model, with its separate
plugin ABI, its Source and Reaction traits and its state stores and write-ahead
logs, is gone. The [plugin architecture](../../components/plugin-architecture.md)
describes the model; this note maps old names to new ones for code and
configuration written against the earlier model.

There are no compatibility aliases and no automatic migration of stored data.

## Crates and folders

The plugin crates moved from `components/computation-plugins/` and
`components/computation-*` into type folders under `components/`, and took
over the package names of the legacy crates they replace, with a new version.

| Before | Now | Package |
|---|---|---|
| `computation-plugins/sources/<x>` (`drasi-computation-source-<x>`) | `components/sources/<x>` | `drasi-source-<x>` |
| `computation-plugins/bootstrappers/<x>` (`drasi-computation-bootstrap-<x>`) | `components/bootstrappers/<x>` | `drasi-bootstrap-<x>` |
| `computation-plugins/sinks/<x>` (`drasi-computation-sink-<x>`) | `components/reactions/<x>` | `drasi-reaction-<x>` |
| `computation-plugins/transformers/<x>` (`drasi-computation-transformer-<x>`) | `components/continuous-models/<x>` | `drasi-continuous-<x>` |
| `computation-plugins/common/<x>` (`drasi-computation-<x>-common`) | `components/<x>-common` | `drasi-<x>-common` |
| `drasi-computation-secret-store-file` | `components/secret_stores/file` | `drasi-secret-store-file` |
| `drasi-computation-identity-test-fixture` | `components/identity/test-fixture` | `drasi-identity-test-fixture` |
| `computation-contracts` | `components/contracts` | `drasi-contracts` |
| `computation-plugin-abi` | `components/plugin-abi` | `drasi-plugin-abi` |
| `computation-plugin-sdk` | `components/plugin-sdk` | `drasi-plugin-sdk` |
| `state_stores/redb` (configuration store part) | `components/config_stores/redb` | `drasi-config-store-redb` |
| `sources/mapping` (`drasi-source-mapping`) | `components/mapping-common` | `drasi-mapping-common` |
| `*/NATIVE-*-GUIDE.md`, `computation-plugins/*.md` | `sources/SOURCE-GUIDE.md`, `bootstrappers/BOOTSTRAP-PROVIDER-GUIDE.md`, `continuous-models/CONTINUOUS-MODEL-GUIDE.md`, `reactions/REACTION-GUIDE.md`, `PLUGINS.md`, `STANDARD-COMPONENTS.md`, `reactions/REACTION-INPUT.md`, `network-common/NETWORK.md` | – |

Plugin kinds (`drasi.postgres/changes`, ...), the ABI family `computation`, the
binary ABI marker and the FFI symbol names did not change, so OCI references
stay the same. The plugin ABI version is **0.1.0**.

The legacy crates (the legacy `drasi-plugin-sdk` 0.19 ABI, `drasi-ffi-primitives`,
legacy sources, reactions, bootstrap providers, identity providers, secret
stores, the redb state store and WAL, and `oracle-common`, `neo4j-common` and
`kubernetes-common`) are kept in [`components/legacy/`](../../components/legacy/README.md)
for reference. They are not workspace members, are not built or tested, and
nothing may depend on them.

## Components that replace removed ones

| Removed | Use instead |
|---|---|
| Legacy source, reaction and bootstrap plugins | The plugin of the same system under `components/{sources,reactions,bootstrappers}`; families without a plugin are listed in [remaining work](computation-graph-remaining-work.md#cw-44) |
| `drasi-source-application`, `drasi-reaction-application`, `drasi-bootstrap-application` | DrasiLib's built-in [application components](application-components.md) (`drasi_lib::application`) |
| `drasi_source_sqlite::native` static factory | The SQLite source plugin; write through its REST API or its handle |
| `snapshot-test` reaction | The capture reaction (`drasi-reaction-capture`) |
| Legacy file, keyring and Azure Key Vault secret stores | The file secret store plugin; keyring and Azure Key Vault are not ported yet |
| Legacy AWS, Azure and test identity providers | The test identity provider plugin; AWS and Azure are not ported yet |
| `IndexBackendPluginDescriptor`, `LegacyIndexProviderAdapter` | Index provider plugins (`drasi_index_rocksdb::computation::plugin()`, `drasi_index_garnet::computation::plugin()`) |
| State stores (`StateStoreProvider`) | Component state (`HostServices::component_state`) for plugin state; consumer progress stored in the query's index provider for delivery positions |
| Write-ahead logs (`WalProvider`) | Durable source admission through a persistent QoS journal (a `qos` resource entry with `admission` recovery); it never drops an accepted write, so `OverwriteOldest` has no counterpart: a full journal refuses the submission |
| The linked query runtime (`ContinuousQueryFactory::default()`, `drasi/continuous-query`) | The query plugin, registered with `with_query_factory(plugin.query_factory()?)` |

## DrasiLib APIs

| Removed | Replacement |
|---|---|
| `DrasiLibBuilder::with_source*`, `with_reaction*`, `with_*_metadata`, `with_bootstrap_for_source_by_name` | `with_component_factories` and `with_components(ComponentBatch)`; built-in application components for in-process input and output |
| `DrasiLib::add_source*`, `create_source*`, `add_reaction*`, `create_reaction*`, `update_source_*`, `update_reaction_*` | `add_components`, `create_managed_component`, `apply_desired_state` |
| `with_state_store_provider`, `with_wal_provider` | See the table above |
| `with_identity_provider`, `with_secret_store_provider` | `identity` and `secretStore` resources backed by provider plugins (`HostManagementResources::with_provider_instance`) |
| `add_storage_backend`, `DrasiLibConfig.storage_backends`, `StorageBackendSpec::Plugin`, `IndexFactory`, `StorageBackendConfig` | `with_index_provider` / `with_default_index_provider` with a `ComputationIndexProvider`; a query's storage names a registered provider |
| `with_ordinary_component_resolver`, `OrdinaryComponent*` records, `ManagementOptions.ordinary`, `DesiredInstance.ordinary`, `NewComponentDefinition::Ordinary`, `ComponentUpdateDefinition::Ordinary`, `create_managed_ordinary_component` | Graph component definitions: `NewComponentDefinition::Component`, `ComponentUpdateDefinition::Component` |
| `get_reaction_metrics_*`, `get_lifecycle_metrics`, `borrow_computation_source/reaction_*`, `computation_plugin_services` | Component status, events and telemetry |
| `DrasiLib::default_middleware_registry()`, `middleware_registry()` and the `middleware-*` features of `drasi-lib` | The query plugin's `middleware-*` features and `drasi_continuous_query::default_middleware_registry()` |
| `ResourceRole::LegacySource`, `LegacyReaction`, `Wal`, `SourceSubscription` | – (`ResourceRole::StateStore` remains for QoS journals) |
| Query input `nodes` and `relations` label selections | Select labels in the graph; a query input with a label selection is refused |

The Host SDK's legacy loader, proxies and callbacks are removed. `PluginLoader`
loads only plugins of the `computation` ABI family and reports any other
library as an "unsupported plugin ABI"; `HostVersionInfo` carries only the host
target.

## Renamed types

| Before | Now |
|---|---|
| `NativeComponent`, `NativeSource`, `NativeTransformer`, `NativeSink`, `NativeService`, `NativeManagement` | `PluginComponent`, `PluginSource`, `PluginTransformer`, `PluginSink`, `PluginService`, `PluginManagement` |
| `NativeInputBindings`, `NativeBootstrapInput`, `NativeDurableBootstrapInput`, `NativeDurableOutput`, `NativeConsumer`, `NativeTransactionalConsumer`, `NativeControlHandler`, `NativeBootstrapProvider`, `NativeSourceBootstrapCoordinator` | The same names with a `Plugin` prefix |
| `NativeProcessing`, `NativeProcessingContext`, `NativeTransactionContext`, `NativeScheduling`, `NativeAdmission`, `NativeSourceProgress`, `NativeOutputSnapshots`, `NativeOutputSnapshot` | The same names with a `Host` prefix |
| `NativeConsumerProgress` | Removed; a producer reads its own port view of its subscribers' progress through `source_progress` (`HostSourceProgress`) |
| `NativeSourceBootstrap` | `SourceBootstrapPairing` |
| `NativeLease`, `NativeTimingLease` | `TimingLease` |
| `NativePlugin` (Host SDK) | `PluginLibrary` |
| `NativeFactory`, `NativeServices`, `NativeFailure` | `PluginComponentFactory`, `PluginServices`, `PluginFailure` |
| Host SDK proxies and resources (`NativeComponentProxy`, `NativeConsumerProxy`, `NativeBootstrapFactory`, `NativeProcessingResource`, ...) | The same names with a `Plugin` prefix |
| `NativeConsumerConfig`, `NativeOutputSnapshotsConfig`, `NativeOutputSelector` | `ConsumerDeliveryConfig`, `OutputSnapshotsConfig`, `OutputSnapshotSelector` |
| `NativeSpanCollector`, `NativeTelemetryError`, `with_native_span_collector` | `PluginSpanCollector`, `PluginTelemetryError`, `with_plugin_span_collector` |
| `NativeQuery`, `NativeQueryScope`, `NativeQueryObserver` | `GraphQuery`, `QueryTransactionScope`, `QueryTransactionObserver` |
| `NewComponentDefinition::Native`, `ComponentUpdateDefinition::Native`, `PipeRepresentation::NativeProvider` | `::Component` (wire tag `component`), `::Component`, `PipeRepresentation::GraphProvider` |
| `InstanceConfigurationSnapshot` native components | `graph_components` |
| `LoggingError::LegacyFilter`, `LegacySpanContext` | `PluginLogFilter`, `PluginLogSpanContext` |
| `QueryChangeCodec::to_legacy_result`, `legacy_snapshot_rows` | `to_query_result`, `snapshot_json_rows` |
| `LegacySourceMetadata` | `SourceChangeMetadata` |
| `NativeSettings` (shared database engines) | `CdcSettings`; modules `drasi_mssql_common::cdc`, `drasi_mysql_common::replication`, `drasi_sqlite_common::execution` |
| `RestSettings::legacy` (SQLite) | `RestSettings::unauthenticated` |

## Configuration, wire and environment names

| Before | Now |
|---|---|
| Recipe kind `nativeConsumer` | `consumerDelivery` |
| Recipe kind `nativeOutputSnapshots` | `outputSnapshots` |
| Recipe kind `nativeIdentity` | `identity` (with an identity provider plugin) |
| Single host `secrets` | Named `secretStore` resources; the `configuration` recipe no longer falls back to a host secret store |
| Source metadata annotation `drasi.legacy-source.v1` | `drasi.source-change.v1` |
| SQLite journal tables `__drasi_native_{state,outbox,consumers,bootstrap}_v1` | `__drasi_journal_{state,outbox,consumers,bootstrap}_v1` |
| `DRASI_NATIVE_PLUGIN_DIR` | `DRASI_PLUGIN_DIR` |
| `DRASI_NATIVE_ARITHMETIC_PLUGIN`, `DRASI_NATIVE_RECOVERY_PLUGIN`, `DRASI_NATIVE_SHARED_CRASH_*` | `DRASI_ARITHMETIC_PLUGIN`, `DRASI_RECOVERY_PLUGIN`, `DRASI_SHARED_CRASH_*` |

## Several subscribers on one source

Every source kind serves any number of subscribers, and each subscriber keeps
its own pipe and saved position, so the separate shared source kinds and the
consumer-progress resources are gone:

| Before | Now |
|---|---|
| `drasi.postgres/shared-changes`, `drasi.postgres/shared-transactions` and their shared bootstrap providers | `drasi.postgres/changes`, `drasi/postgres-transactions` with `drasi.postgres/coordinated-row-bootstrap` or `drasi.postgres/coordinated-bootstrap` |
| `drasi.mysql/shared-transactions`, `drasi.mysql/shared-changes`, `drasi.mysql/shared-positional-changes` and their shared bootstrap providers | `drasi.mysql/transactions` with `drasi.mysql/coordinated-bootstrap`, or `drasi.mysql/changes` and `drasi.mysql/positional-changes` |
| `drasi.sqlite/shared-transactions` and `drasi.sqlite/shared-bootstrap` | `drasi.sqlite/replay-transactions` with `coordinatedSnapshot: true` and `drasi.sqlite/coordinated-bootstrap` |
| Recipe kind `consumerProgress`, and a query's `sourceProgress` resource bound to a source's `source_progress` | A source reads its own port view; its optional `source_progress` binding names the IndexBackend resource that keeps the view |
| `ConsumerProgressView`, `ConsumerProgressSnapshot` and the `consumer_progress` service | `SourceProgressSnapshot` of the source's port view, read through `source_progress` |
| The ABI `consumer_progress` extension | The optional `position_policy_v1` extension (`PluginPositionPolicyV1`) |

Saved progress from the shared kinds is not read, so those queries take a new
snapshot once.

## Make targets

| Before | Now |
|---|---|
| `check-native-dependencies` | `check-plugin-dependencies` |
| `build-native-*-plugins`, `build-native-query-plugin` | `build-test-plugins` |
| `build-native-context-fixtures`, `test-native-context` | `build-context-fixtures`, `test-plugin-context` |
| `build-native-telemetry-fixtures`, `test-native-telemetry` | `build-telemetry-fixtures`, `test-plugin-telemetry` |
| `test-native-query-observability` | `test-query-observability` |
| `test-native-{network,mysql,mssql,sqlite}` | `test-{network,mysql,mssql,sqlite}-plugins` |
| `test-native-storedproc-crash`, `test-native-paired-crash` | `test-storedproc-crash`, `test-paired-crash` |

`make check-code-names` refuses "native", "legacy" and "ordinary" in code
outside comments and `components/legacy/`.

## Cargo features

| Removed feature | Now |
|---|---|
| `drasi-lib` `middleware-*` | Features of `drasi-continuous-query` |
| `drasi-core/computation`, `drasi-index-{rocksdb,garnet}/computation` | Always built |
| `drasi-contracts` `metrics-facade`, `tracing-context` | Always built |
| `drasi-middleware/engine-adapter` | Always built |
| `*-common/native*`, `drasi-mysql-common/api`, `client` (merged into `storedproc`) | Removed or folded into the crate |
| `plugin-descriptor` on index crates | Removed with the descriptor loader |
| `drasi-instance-host/dynamic-plugin` | Removed; the fixture always exports |
| `drasi-lib/computation-rocksdb-tests`, `lib-integration-tests/garnet-tests` | Removed; the tests always build |

Every plugin keeps its `dynamic-plugin` feature for the shared-library exports.

## Stored data

Stored formats changed without migration; old data is refused, never
reinterpreted:

- `DesiredInstance` is stored format 3. A record written by an earlier release,
  including one with legacy source and reaction records, fails with
  `UnsupportedDesiredInstanceVersion`.
- The redb configuration store uses database formats 11 and 12. Earlier
  databases are refused at open with the supported formats and an instruction
  to use a fresh database.
- State store and WAL data are not read. Journals, component state and consumer
  progress start empty, so sources and queries bootstrap again.

Back up what you need, start with fresh storage, and let queries rebootstrap.
