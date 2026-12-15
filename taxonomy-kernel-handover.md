# Taxonomy implementation handover

The kernel naming and taxonomy changes and their local follow-through are
implemented in the existing checkouts. Plugin packages, documentation,
examples, Drasi Server, learning-drasi-server and test-infra now use the
same taxonomy. The follow-through is qualified locally; external plugin
publication remains separate.

The original kernel commits below were pushed on
`agentofreality-parallel-computation-graph-recovery`. The backlog keeps the
stable records [CW-173 to CW-178](lib/docs/computation-graph-remaining-work.md#cw-173).
The corresponding Server work (SW-62) is complete. CW-178 remains
user-deferred. The owner left external plugin publication to the normal
release process, separate from verified local changes.

"Kernel" here means `core`, `core-types`, `lib` (DrasiLib), `components/contracts`, `components/plugin-sdk`, `components/plugin-abi`, `components/host-sdk`, `components/instance-host`, `components/testing`, `components/config_stores`, `lib-integration-tests` and `xtask`.

## Commits

| Commit | Change |
|---|---|
| `42f7c8d53` | Settings structs generated from each kind's configuration schema (the earlier uncommitted work, committed on its own) |
| `e22aecdfc` | Kinds are written `<publisher>.<role>/<name>` |
| `225ab7783` | `storage` section and field become `stateStores` and `stateStore` |
| `c10cdf808` | `ResourceRole` (three resource roles) and `ResourcePurpose` (DrasiLib's 13 values) |
| `ddc82e868` | `ComponentSemanticKind` removed: components report a role and a kind, and a Continuous Query is a flag |
| `3ed0635b2` | Index provider names become state store names |
| `598f960a5` | Capabilities `indexedState` and `keyValueState` |
| `b7cfcea23` | Cargo metadata key `name`, and the package-name check |
| `26afbcfd4` | Components require `indexedState` or `keyValueState` of the stores they use |
| `9014350b5` | Five `AGENTS.md` files follow the naming and storage-service changes |
| `d4d91ae3a` | The plugin publication workflow runs on pushes to `main-cg`, not this branch |
| `e3387c0de` | `as_continuous_query` is `with_continuous_query` |
| `f9aaf44fd` | A published plugin's metadata has `package` and `name`, and the annotation `io.drasi.plugin.name` |
| `0f2f2b87a` | `StateStore::provider_dependency` is `state_store_dependency` |
| `bc4b334f0` | CW-161 replaced in the backlog by the open work (CW-173 to CW-178) |

## Original kernel test status

This is the historical kernel gate run of 2026-12-15, on the tree of
`0f2f2b87a`, not the follow-through qualification result.

| Gate | Result |
|---|---|
| `cargo fmt -- --check`, `make check-code-names`, `make check-plugin-dependencies`, `make clippy` | Pass |
| Foundation crates | 749 of 749 |
| `make build-test-plugins` | Pass |
| Workspace tests | 6,067 of 6,068 |
| Host SDK tests | 915 of 917 |
| Host SDK with `otel-context` | 26 of 26 |
| Host SDK without default features | 7 of 7 |
| Doctests | Pass |

Three tests fail. Two failed in the same way before this work. The third failed once, and I did not find its cause:

- `drasi-host-sdk::sqlite_components components::coordinated::subscribers::sqlite_subscribers_are_independent_multi_thread_static_and_dynamic` failed once, in the run of 2026-12-15: with `dynamic=true`, one subscriber did not receive the last two changes within the test's wait. It passed in the ten earlier full runs of this work, and in 5 of 5 runs on its own on the same tree. The commits since the previous full run rename two methods and the published plugin's metadata fields, and none of them is on this test's path. It is not in the list of intermittent tests (CW-124).
- `drasi-host-sdk::migration crash::migration_crash_recovers_without_loss_or_duplication` failed the same way before this work, at `3a2920674`.
- `drasi-mysql-common capture::connection::tests::require_without_a_ca_verifies_the_server_certificate` is intermittent on this Mac. The client checks the server certificate against the system trust store inside a five-second limit, and the test timed out in every full run during this work. It passes when rerun, sometimes on the second attempt. It passed in the full run at `3a2920674`, and this work changed only a comment in its crate.

Each stage was committed after a full gate run, except the three code commits of 2026-12-15 (`e3387c0de`, `f9aaf44fd`, `0f2f2b87a`), which share the one run above. Where a run found failures that the stage had caused, I fixed them and reran the affected checks, not always the whole run. For example, stage 4's run found a lint in a test fixture, and I reran the format check and clippy but not the test suites; stage 6's run found one Host SDK test that expected a store to provide only `persistence`, and I reran its test program (8 of 8). The last stage's first run found 24 Host SDK tests that built a resource by hand without its store's claims, and one lint; I fixed them and ran the whole gate again. That second run is the one above, and it vouches for the whole tree.

Container tests that are ignored by default were not run.

## Follow-through qualification

| Area | Result |
|---|---|
| Core formatting, naming, dependency policy and all-target Clippy | Pass |
| CW-176/CW-177 focused kernel tests | 84 passed; 44 final capability/lifecycle regressions passed |
| Core foundation and workspace | 749/749 and 6,071/6,071 passed; 166 workspace tests skipped |
| Full Host SDK feature selections | 919/919 passed, 78 skipped; `otel-context` 26/26 and no-default-features 7/7 passed |
| Doctests | Workspace: 123 passed, five ignored; Host SDK: two passed |
| Renamed plugin tests, xtask tests, focused Host SDK regressions | 366, 58 and 22 passed respectively |
| Dynamic libraries | All 35 rebuilt and staged together |
| Developer guide and Stockroom | Book checker, all-feature Clippy, seven network lessons, 40 recovery cycles and 120 Ctrl-C shutdowns passed |
| Examples and test-infra | Standalone builds and Rust/UI/tooling tests passed; one GPU database test ignored and one UI test skipped |
| Drasi Server | 344 Rust checks, 87 Python tests and 18 dynamic-plugin smoke checks passed; SDK/UI and Trading checks passed |
| Final Server binary | Locked rebuild against final Core and 18 plugin smoke checks passed; live HTTP verified five healthy components, query output, role/kind reporting, events and resources; all 35 staged plugin hashes unchanged |
| Learning | Static suites and six live tutorial acceptance runs passed, including PostgreSQL 15/16, MySQL 8 and local Podman/k3d scenarios |
| Committed seed corpus | All 117 seeds, 51 catalogue kinds, five regression tests, 137 links and 11 YAML examples validated |
| Runtime atlas | Freshness and whitespace checks passed against the final implementation |

These are local macOS checks, not qualification of every external database,
the full GPU deployment or every release platform. The original baseline
failures above remain historical evidence; a new failure is not assumed to
have the same cause.

The migration test's deliberate crash point was corrected during this
qualification: `process::exit` ran RocksDB exit handlers while workers
were active, confirmed by a native crash report. The test now uses
`libc::_exit` at that point, with the same exit code and no production
cleanup change. It passed 10/10 targeted repetitions after failing 2/5
before. An untouched-baseline reproduction was not repeated; the original
results above are preserved as historical evidence.

Seed validation is structural/topological. The pre-existing
[MySQL programmatic-snapshot caveat](lib/docs/ideal-seeds/drasi-server/examples/mysql/server.programmatic.yaml)
remains: its temporary progress store cannot satisfy required persistence.
The taxonomy migration does not choose a new persistence lifecycle for it.

## What changed, by stage

### 1. Kinds

Every kind is `<publisher>.<role>/<name>`. The role is one of `source`, `bootstrap-provider`, `continuous-model`, `reaction`, `service`, `state-store`, `secret-store`, `identity-provider`. The format and the role are checked when the SDK builds a plugin definition, when DrasiLib registers a factory, and when a definition is compiled.

| Role | Old | New |
|---|---|---|
| source | `drasi.bridge/source` | `drasi.source/bridge` |
| source | `drasi.standard/counter` | `drasi.source/counter` |
| source | `drasi.network/grpc-source` | `drasi.source/grpc` |
| source | `drasi.network/http-source` | `drasi.source/http` |
| source | `drasi.standard/mock` | `drasi.source/mock` |
| source | `drasi.mssql/changes` | `drasi.source/mssql-changes` |
| source | `drasi.mysql/changes` | `drasi.source/mysql-changes` |
| source | `drasi.mysql/untracked-transactions` | `drasi.source/mysql-untracked-transactions` |
| source | `drasi.mysql/transactions` | `drasi.source/mysql-transactions` |
| source | `drasi.mysql/positional-changes` | `drasi.source/mysql-positional-changes` |
| source | `drasi.network/otel-source` | `drasi.source/otel` |
| source | `drasi.postgres/transactions` | `drasi.source/postgres-transactions` |
| source | `drasi.postgres/changes` | `drasi.source/postgres-changes` |
| source | `drasi.sqlite/changes` | `drasi.source/sqlite-changes` |
| source | `drasi.sqlite/transactions` | `drasi.source/sqlite-transactions` |
| source | `drasi.sqlite/replay-transactions` | `drasi.source/sqlite-replay-transactions` |
| source | `drasi.test/sequence` | `drasi.source/test-sequence` |
| source | `drasi.lib/topology` | `drasi.source/topology` |
| source | `drasi.lib/query-scheduled-source` | `drasi.source/query-scheduled` |
| source | `drasi.lib/configuration-changes` | `drasi.source/configuration-changes` |
| source | `drasi.lib/application-source` | `drasi.source/application` |
| source | `drasi.kubernetes/changes` | `drasi.source/kubernetes-changes` |
| bootstrap provider | `drasi.network/http-bootstrap` | `drasi.bootstrap-provider/http` |
| bootstrap provider | `drasi.mssql/coordinated-bootstrap` | `drasi.bootstrap-provider/mssql-coordinated` |
| bootstrap provider | `drasi.mssql/snapshot` | `drasi.bootstrap-provider/mssql-snapshot` |
| bootstrap provider | `drasi.mysql/coordinated-bootstrap` | `drasi.bootstrap-provider/mysql-coordinated` |
| bootstrap provider | `drasi.mysql/snapshot` | `drasi.bootstrap-provider/mysql-snapshot` |
| bootstrap provider | `drasi.postgres/coordinated-bootstrap` | `drasi.bootstrap-provider/postgres-coordinated` |
| bootstrap provider | `drasi.postgres/coordinated-changes-bootstrap` | `drasi.bootstrap-provider/postgres-coordinated-changes` |
| bootstrap provider | `drasi.postgres/snapshot` | `drasi.bootstrap-provider/postgres-snapshot` |
| bootstrap provider | `drasi.sqlite/coordinated-bootstrap` | `drasi.bootstrap-provider/sqlite-coordinated` |
| bootstrap provider | `drasi.sqlite/snapshot` | `drasi.bootstrap-provider/sqlite-snapshot` |
| bootstrap provider | `drasi.standard/mock-bootstrap` | `drasi.bootstrap-provider/mock` |
| bootstrap provider | `drasi.test/sequence-bootstrap` | `drasi.bootstrap-provider/test-sequence` |
| bootstrap provider | `drasi.lib/application-bootstrap-provider` | `drasi.bootstrap-provider/application` |
| bootstrap provider | `drasi.standard/script-file-bootstrap` | `drasi.bootstrap-provider/script-file` |
| bootstrap provider | `drasi.kubernetes/snapshot` | `drasi.bootstrap-provider/kubernetes-snapshot` |
| continuous model | `drasi.standard/arithmetic` | `drasi.continuous-model/arithmetic` |
| continuous model | `drasi.standard/geometry` | `drasi.continuous-model/geometry` |
| continuous model | `drasi.standard/middleware` | `drasi.continuous-model/middleware` |
| continuous model | `drasi.standard/stateful-middleware` | `drasi.continuous-model/stateful-middleware` |
| continuous model | `drasi.standard/optimization` | `drasi.continuous-model/optimization` |
| continuous model | `drasi.standard/policy` | `drasi.continuous-model/policy` |
| continuous model | `drasi.query/indexed` | `drasi.continuous-model/query` |
| continuous model | `drasi.standard/view` | `drasi.continuous-model/view` |
| continuous model | `drasi.lib/middleware` | `drasi.continuous-model/transactional-middleware` |
| continuous model | `drasi.lib/transaction` | `drasi.continuous-model/transaction` |
| continuous model | `drasi.lib/source-time-merge` | `drasi.continuous-model/source-time-merge` |
| continuous model | `drasi.lib/application-continuous-model` | `drasi.continuous-model/application` |
| continuous model | `drasi.test/keyed-total` | `drasi.continuous-model/test-keyed-total` |
| continuous model | `drasi.test/map-filter` | `drasi.continuous-model/test-map-filter` |
| reaction | `drasi.bridge/reaction` | `drasi.reaction/bridge` |
| reaction | `drasi.standard/capture` | `drasi.reaction/capture` |
| reaction | `drasi.network/grpc-reaction` | `drasi.reaction/grpc` |
| reaction | `drasi.network/grpc-delivery` | `drasi.reaction/grpc-delivery` |
| reaction | `drasi.network/http-reaction` | `drasi.reaction/http` |
| reaction | `drasi.network/http-delivery` | `drasi.reaction/http-delivery` |
| reaction | `drasi.standard/log` | `drasi.reaction/log` |
| reaction | `drasi.standard/profiler` | `drasi.reaction/profiler` |
| reaction | `drasi.network/sse-reaction` | `drasi.reaction/sse` |
| reaction | `drasi.mssql/storedproc` | `drasi.reaction/mssql-storedproc` |
| reaction | `drasi.mysql/storedproc` | `drasi.reaction/mysql-storedproc` |
| reaction | `drasi.postgres/storedproc` | `drasi.reaction/postgres-storedproc` |
| reaction | `drasi.test/recorder` | `drasi.reaction/test-recorder` |
| reaction | `drasi.test/delivery-recorder` | `drasi.reaction/test-delivery-recorder` |
| reaction | `drasi.test/results-view` | `drasi.reaction/test-results-view` |
| reaction | `drasi.lib/application-reaction` | `drasi.reaction/application` |
| reaction | `drasi.network/dashboard` | `drasi.reaction/dashboard` |
| service | `drasi.lib/application-service` | `drasi.service/application` |
| state store | `drasi.rocksdb/indexes` | `drasi.state-store/rocksdb` |
| state store | `drasi.garnet/indexes` | `drasi.state-store/garnet` |
| state store | `memory` | `drasi.state-store/memory` |
| state store | `application` | `drasi.state-store/application` |
| secret store | `drasi.file/secret-store` | `drasi.secret-store/file` |
| identity provider | `drasi.test/identity` | `drasi.identity-provider/test` |

Plugin metric names carry the kind, so each changed with its kind: `drasi.plugin.drasi-postgres-changes.x` is now `drasi.plugin.drasi-source-postgres-changes.x`.

### 2. State stores in a definition

The section `storage` is `stateStores`. The field `storage` is `stateStore` on components, `admission`, pipes and `defaults` (and under `defaults.stateStore.<role section>`). In Rust: `GraphDefinition.state_stores`, `state_store` on the entry types, `ComponentBindings.state_store`.

### 3. Resource role and resource purpose

- `ResourceRole { StateStore, SecretStore, IdentityProvider }` in `drasi-contracts` replaces the SDK's `ProviderCategory` and the contracts' `ProviderSection`. Fields `section` and `category` are `role`.
- `Role` in `drasi-contracts` is the one enumeration of all eight roles. `ComponentRole` keeps the five graph component roles.
- DrasiLib's 13-value type is `ResourcePurpose`, with field and accessor `purpose`. `IndexBackend` is `StateStore`, and the old `StateStore` value is `State`.
- Resource IDs are `state-store/<name>`, `secret-store/<name>`, `identity-provider/<name>` (they were `storage/`, `secret-store/`, `identity/`).
- Host SDK: `PluginCategory` is gone, and `PluginKindEntry.role` is one of the eight roles.

### 4. Role, kind and the Continuous Query flag

`ComponentSemanticKind` is removed.

- Events, logs, the graph view and inspection report `role` (a `ComponentRole`) and `kind` (the kind string). `ComponentEvent { role, kind }`, `LogMessage.role`, `ComponentLogKey.role`, `ComponentNode { role, kind }`, `ComponentEntity.kind`, `ComponentConflict.role`.
- Runtime information and snapshots: `source_type`, `reaction_type` and `model_type` are `kind`. The `semantic_kind` fields are gone.
- A Continuous Query is a continuous model whose descriptor carries a flag: `ComponentDescriptor::with_continuous_query()` (first named `as_continuous_query`), `is_continuous_query()`, JSON key `continuous_query` (written only when true). A plugin declares it with `Capabilities { continuous_query: true }`, and only a continuous model may.
- Log subscription takes a `ComponentRole`. A query's logs are under `ContinuousModel`.
- Telemetry: metric labels `component_role` and `component_kind` (the kind string, or `none`). The operation span attribute `component_kind` holds the kind string, and the `implementation` attribute is removed. The log-routing span field `component_type` is `component_role`.
- The frame a host sends to create a plugin component no longer carries a semantic kind.

### 5. Index provider names become state store names

| Old | New |
|---|---|
| `drasi_core::…::IndexProvider`, `InMemoryIndexProvider` | `StateStore`, `InMemoryStateStore` |
| SDK `IndexProviderFactory`, `IndexProviderRequest` | `StateStoreFactory`, `StateStoreRequest` |
| SDK `ProviderFactory::Indexes`, `::Identity` | `ProviderFactory::StateStore`, `::IdentityProvider` |
| SDK feature `indexes` | `state-stores` |
| SDK trait `StateStore` (a continuous model's own state) | `ModelState` |
| Host SDK `IndexProviderEntry`; `ProviderEntry`, `InstanceResource`, `ApplicationProvider` variants `Indexes`, `Identity` | `StateStoreEntry`; variants `StateStore`, `IdentityProvider` |
| DrasiLib `with_index_provider`, `with_default_index_provider`, `with_versioned_index_provider` | `with_state_store`, `with_default_state_store`, `with_versioned_state_store` |
| DrasiLib `QueryIndexProviderResource`, `index_provider_claims` | `QueryStateStoreResource`, `state_store_claims` |
| DrasiLib `IndexProviders`, `UnknownIndexProvider`, module `drasi_lib::indexes` | `StateStores`, `UnknownStateStore`, module `drasi_lib::state_stores` |
| DrasiLib `StorageBackendRef`, `StorageBackendSpec`, `QueryConfig.storage_backend`, `Query::with_storage_backend` | `StateStoreRef`, `StateStoreSpec`, `state_store` (JSON `stateStore`), `with_state_store` |
| DrasiLib `StorageDefault`, `RoleStorage` | `StateStoreDefault`, `StateStoreByRole` |
| Stored resource entry kinds `indexes`, `memoryIndexes`, `identity` | `stateStore`, `memoryStateStore`, `identityProvider` |
| Stored fields `SourceProgress.indexes`, `SourceTimeMergeStorage.indexes` | `stateStore` |
| `StateStore::provider_dependency` (the store a wrapping store is built over) | `state_store_dependency` |

### 6. Capabilities

- `Capability::IndexedState` (`indexedState`) and `Capability::KeyValueState` (`keyValueState`) join the closed set, which now has 23. Both are asked of the resource bound to a slot and are checked by rule M1.h, like `persistence`.
- Every state store provides both. A store kind lists them with `KindCapabilities::state_store()`. The Host refuses a store whose kind does not list them ("claims a capability outside its lists"). DrasiLib derives them for a store object the program supplies and for the memory store (`drasi_contracts::state_store_claims`, `state_services`).
- A temporary store keeps both services and loses only `persistence`. Before, it provided nothing.
- RocksDB and Garnet declare both.
- Components require them. The full mapping, and the two places where the code differs from the accepted draft, are under "Which slot requires which storage service" below. In short:
  - The Host adds the requirement for each Host service a plugin declares, to the kind's lists and to each declaration with the slot bound: `indexedState` of `processing`, and `keyValueState` of `state`, `source_progress`, `input_progress` and `delivery`. No plugin's source changed.
  - DrasiLib's middleware, transaction and source time merge continuous models require `indexedState` of their store slot when they are persistent.
  - The definition check refuses a durable `qos` or retained journal, a source's admission journal, and shared storage whose store does not provide `indexedState`. The Host refuses to build one. Shared QoS also checks its shared-storage handle at binding.
  - Delivery tracking requires `keyValueState` of its store for any component, application components included.
  - A declared (`QueryConfig`) query requires `indexedState` of `indexes`, including process-local batches. An application component's `storage` slot states no requirement.
- A resource handle that a program builds by hand for one of those slots must carry its store's claims (`drasi_lib::graph::state_store_claims`), or the component is refused at binding. The Host does this for every resource it resolves from a definition.
- The definition check tests each capability a slot requires on its own. Before, a slot that required two reported both when its store lacked one.

### 7. Packaging

- `[package.metadata.drasi-plugin]` names the published plugin name with the key `name`. It was `kind`. xtask refuses the old key. 36 manifests changed: 35 in the workspace and the GPU cluster lab's plugin.
- One new check: a package named `drasi-<role>-<name>`, the role written as in a kind, may provide kinds of that role only. It runs wherever factory metadata is validated: when the SDK builds a plugin definition and when a host reads a library's metadata. The functions are `drasi_contracts::package_role` and `check_package_role`.
- The mock plugin provides a source and a bootstrap provider, so its package is `drasi-mock` (it was `drasi-source-mock`), its library `drasi_mock` and its shared library `libdrasi_mock`. Its folder is `components/mock`.
- A published plugin's `metadata.json` has `package` (the Cargo package name) and `name` (the published name). They were `name` and `kind`. The OCI annotation `io.drasi.plugin.kind` is `io.drasi.plugin.name`, and xtask's publication report has `package` and `name`. The repository path `<registry>/plugin/<name>` and the directory tag `plugin.<name>` keep their shape. A host does not read a plugin published before this change, so every plugin must be published again. The signature repair script and its data are unchanged, because they describe artifacts published in the earlier format.

## Which slot requires which storage service

This is the detail behind stage 6: who states each requirement, and which
service each slot needs. The initial implementation in `26afbcfd4` left
two gaps relative to the accepted draft. CW-176 closes both, as described
below.

Two terms used below. A **slot** is a named place where a component is given a resource, such as `processing` or `delivery`. A **Host service** is something the Host does for a plugin and the plugin declares once in its metadata, such as component state or delivery tracking.

Every store on this branch provides both services, so nothing is refused today. When a store lacks one, applying or previewing the definition refuses it at the entry's `stateStore`, in the wording the check already used: "`late-orders` requires `indexedState` of its `processing` [M1.h]; store `positions` provides none: name a store that provides `indexedState`".

### The rule

Whoever reads and writes the store states the requirement. A plugin author never writes it by hand.

| Who uses the store | Who states the requirement |
|---|---|
| The Host, for a plugin's declared Host service | The Host adds it to the kind's lists and to each declaration |
| A DrasiLib built-in continuous model | Its own declaration (`built_in_declaration`) |
| A journal or retained history DrasiLib builds over a store | DrasiLib checks it where the definition names the store |
| An application component's own code | Nothing is declared |

For a Host service, the requirement applies whenever the slot is bound, whatever the store's durability. That differs from `persistence`, which a component requires only when it is configured to be durable. A DrasiLib built-in continuous model opens its store only when it is persistent, so it requires `indexedState` only then.

Which service a use needs:

- **`keyValueState`**: a bounded set of values, each read and written by its key, committed all or none. This is what a source or a reaction keeps.
- **`indexedState`**: everything else. Structures the store looks up in more than one way or in order, and anything committed in one transaction with them. This is what a continuous model and a journal keep.

### The mapping

#### Plugin kinds, by the Host service they declare

| Host service | Slot | What is kept there | Requires |
|---|---|---|---|
| Indexed processing | `processing` | A continuous model's input images, private tables, output and input progress, in one commit. The Continuous Query keeps all its indexes here | `indexedState` |
| Component state | `state` | The component's own key-value entries | `keyValueState` |
| Source progress | `source_progress` | The source's confirmed positions | `keyValueState` |
| Input progress | `input_progress` | Saved input positions, for a continuous model that does not commit them with its state, or a reaction that reports each input handled and is not a delivery reaction | `keyValueState` |
| Delivery reaction | `delivery` | The delivery ledger. With transactional delivery, the reaction's business state is committed with it | `keyValueState` |
| Source admission | `admission` | Nothing of the slot. It is bound to a journal, and the journal has its own requirement, below | none |

`delivery` is always bound, so its requirement goes in the kind's `requires` list, as its `persistence` does. The others go in `mayRequire`, because a kind's declaration can be made while the slot is not bound. The Host adds each of those to a declaration only while its slot is bound.

The kinds this reaches, by the service they declare:

- **Indexed processing:** Continuous Query, Continuous Middleware, Continuous View, Geometry.
- **Component state:** the OpenTelemetry source.
- **Source progress:** the PostgreSQL, SQL Server, MySQL and SQLite sources, in the modes that keep progress.
- **Delivery reaction:** the gRPC and HTTP reactions and the stored-procedure reactions.
- **Source admission:** the bridge source and the network sources (gRPC, HTTP, OpenTelemetry).

I listed these from the code that sets each service. The test components declare several of them too.

#### DrasiLib's own components

| Component | Slot | Requires |
|---|---|---|
| The middleware and transaction continuous models | `indexes` | `indexedState`, when persistent |
| The source time merge | `storage` | `indexedState`, when persistent |
| The declared (`QueryConfig`) form of the Continuous Query | `indexes` | `indexedState`, for durable and volatile stores |

Their `source_progress` slot is bound to an entry on the same store and needs nothing more.

**Declared-query gap closed (CW-176).** Configuration matching receives the
actual resource claims of a process-local batch and existing registry
handles. These claims are not persisted, and an unavailable resource is
left unknown rather than given invented claims. A declared query now
requires `indexedState` of a bound `indexes` slot; a declaration waiting
for its dependencies is checked when they bind. Opaque custom resource
recipes are likewise unknown until resolved, and an old handle's claims
are not applied to a replacement recipe. The plugin's definition-authored
form requires `indexedState` of `processing`. Both forms remain the same
kind.

#### What DrasiLib builds over a store

| Resource | Where the refusal is reported | Requires |
|---|---|---|
| A `qos` pipe's journal, when it is durable | `inputs[n].pipe.stateStore` | `indexedState` |
| A retained history, when it is durable | `inputs[n].pipe.stateStore` | `indexedState` |
| A source's admission journal | `admission.stateStore` | `indexedState` |
| Shared storage | `resources.<resource-id>` in stored-state checking | `indexedState` of the registered store |
| A shared QoS journal | The pipe's `stateStore` when present; `shared_storage` at binding | `indexedState` of its shared-storage handle |

DrasiLib checks these when a definition is applied or previewed, and the Host refuses to build a durable journal over a store that does not provide `indexedState`. A source with a durable admission journal keeps its component state in the journal's store, in the journal's commit, so the journal's requirement covers it.

**Shared-storage gap closed (CW-176).** Shared storage is checked in
stored-state compatibility matching and Host SDK resolution even though
authors cannot declare it in a graph definition. Shared QoS checks the
same capability during configuration matching and low-level binding.
Tests cover valid resources and refusals, including exact diagnostic
locations.

#### Application components

An application component's `storage` slot hands the store to the program's own code, and DrasiLib cannot know what the program does with it. Nothing is declared for it. When the entry has `delivery`, the slot is bound to delivery tracking and takes that row's requirement, which DrasiLib adds for any component.

### A resource built by hand

A program or test that builds a resource handle itself for one of these slots, and does not go through the Host's own resolution, must say what the store provides. The Host does this for every resource it resolves from a definition.

```rust
// Before: accepted.
ResourceHandle::new(
    ResourcePurpose::State,
    Arc::new(PluginProcessingResource::new(provider.clone())),
)

// After: without the store's claims, the component is refused at binding
// (`Incompatibility::Resource { slot: "processing", required: IndexedState }`).
ResourceHandle::new(
    ResourcePurpose::State,
    Arc::new(PluginProcessingResource::new(provider.clone())),
)
.with_claims(drasi_lib::graph::state_store_claims(provider.as_ref()))
```

A handle for a state store itself already carries them when it is built with `QueryStateStoreResource::handle`.

## Plugin follow-through

CW-173's local migration is complete:

- Packages spell role words in full, their metadata names follow the
  packages, and folders use `bootstrap-providers`, `state-stores`,
  `identity-providers` and `mock`.
- State-store types, factories and constants use state-store names.
  Mechanical references in tests, manifests, scripts, CI and examples
  follow them.
- Plugin READMEs, configuration/design documents, standards and the
  publication guide use the current names and storage-service claims.
- Local discovery maps a library to `plugin/<metadata.name>` without
  guessing its role or retaining old aliases.

All plugins still need external republication before registry-based use;
that is release work, not an unfinished local rename.

## Documentation follow-through

The glossary, identifier grammar, technical reference, maintainers guide,
SDK READMEs and developer guide are aligned. Resource examples carry their
store's actual claims. The capability reference covers `indexedState`,
`keyValueState`, M1.h and the closed CW-176 gaps. The plugin catalogue and
publication reference use the current kinds, packages and metadata.

Stockroom's separate workspaces, lessons, settings, metadata and lockfiles
build against the kernel. Its book checker validates excerpts, links,
illustrations and real network/plugin lessons, not just Markdown.
The owner also approved migrating the now-committed `lib/docs/ideal-seeds`
corpus, schema and tools. Its validators and documentation checks pass;
schema version 1 and the handwritten component configurations are
preserved. This is static validation, not execution of every
database-backed seed.

## `AGENTS.md` files

Repository instructions use the current package paths, kinds, role
reporting and storage-service rules. The original kernel instruction
changes are in `9014350b5`; follow-through updates include the root layout,
Stockroom and the CW-176 requirements.

## Examples and consumers

CW-175 and Server's SW-62 are closed locally.

- Drasi Server and test-infra build against the current Core and plugins.
  APIs, clients, tests and examples report role plus kind and use the
  Continuous Query flag.
- Observability's standalone workspace, dashboard and walkthrough use
  `component_role` and `component_kind`.
- The GPU lab's readiness checks and UI use the continuous-model role and
  descriptor flag, not a query role.
- Learning's tutorials, samples, tools, lessons and documents use the
  current Server. The temporary source-build note remains until
  downloadable binaries are published. Live acceptance uses the matched
  local binary and plugins, not incompatible registry artifacts.

## Names kept on purpose

These were decided on 2026-12-15. Do not rename them as part of the taxonomy work.

- **The `Provider*` types** (18 public types in the kernel, among them `ProviderFactory`, `ProviderFactoryMetadata`, `ProviderReference`, `ProviderRegistry`, `ProviderHandle` and `ProviderEntry`), the plugin ABI's `providers` extension and its exported symbol. "Provider" alone is retired in definitions, messages and documents, and stays in these type names. The natural replacement, `Resource*`, is taken: `ProviderHandle` and `ProviderEntry` would collide with `ResourceHandle` and `ResourceEntry`, and the graph uses "resource" for everything bound to a slot.
- **Core's index names**: `IndexBundle`, `create_indexes`, `IndexError` and `IndexBackendPlugin`. They name the query engine's indexes, and the proposal uses them to define `indexedState`.

## Deferred or tracked elsewhere

- CW-176 is closed: declared queries and shared storage state and check
  their storage-service requirements.
- CW-177 is closed: public errors that hold a component role expose
  `role`, with their existing value types and typed causes preserved.
- CW-178 remains user-deferred: a key-value-only state store needs an
  interface and an owner-record design before it is added.
- External publication remains with the release process. The staged
  libraries are local debug macOS arm64 builds, not a cross-platform
  release. Registry credentials, release versions/platforms and signing
  policy must be chosen by the release owner. Exclude test-only plugin
  packages from publication staging; see [plugin publication](components/PLUGINS.md).
