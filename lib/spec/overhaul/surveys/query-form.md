# Survey: the query form of DrasiLib

Read at HEAD `839af5104` (branch main-cg), by reading and searching only. Nothing was built or run. Nothing in the repository was changed. Paths are relative to `drasi-core/`. Sizes are lines, "about" where a part of a file was measured.

Words used here:

- **form**: `QueryConfig` and everything that takes it.
- **entry**: a query written as an entry of a graph definition (`Query::cypher(..)`, YAML, `GraphDefinition`).
- **pipeline**: `PipelineBuilder`, reached with `DrasiLib::pipeline()`. It takes the form's type.
- **face**: the wrapper `ContinuousQueryFactory` in `lib/src/graph/query.rs`.
- **shared**: a definition entry reaches it at run time, so it must not simply be deleted.

## 0. The main points

1. An entry can say everything a caller needs, with two exceptions to settle: `with_default_state_store` has no effect on entries (4.3, gap G1), and delete-and-recreate of a persistent query works differently (gap G2).
2. The form's types are not form-only. Today the schema report, graph metadata and `component_metrics` read an ENTRY through `ResolvedQueryConfig` and `AssignedQueryConfig` (`lib/src/graph/runtime/inspection.rs:243`). Those reads must be rewritten first.
3. The pipeline takes the form's type, and the form's assembly is built with the pipeline. So plan step 1.3 cannot finish before 1.4. The order must be: callers of both, then the form's run path, then the pipeline, then the types.
4. The separate start of queries (`start_queries`) is form-only. It can go in stage 1. `start_query`, `stop_query` and `query_members` are shared and stay for stage 4.
5. The largest work is not the deletion. It is about 185 unit tests inside lib/src that use the form with the in-process test query.

## 1. The items of the form

### 1.1 Configuration types

| Item | Place | Size |
|---|---|---|
| `query_configuration!` macro, `QueryConfig` | `lib/src/config/schema.rs:230`, `:284` | about 195 together |
| `AssignedQueryConfig` | `lib/src/config/schema.rs:425` | about 18 |
| `QuerySettings` | `lib/src/config/schema.rs:443` | about 9 |
| `ResolvedQueryConfig` | `lib/src/config/schema.rs:452` | about 12 |
| `query_configuration_methods!` and the conversions (`into_settings`, `check_declarations`, `with_assigned_id`, `with_identity`, `into_resolved`, `into_authoring`, `execution_settings`, `into_assigned`) | `lib/src/config/schema.rs:464-690` | about 225 |
| `DrasiLibConfig.continuous_models` and its checks | `lib/src/config/schema.rs:200`, `:721-752` | about 35 |
| `DrasiLibConfig.priority_queue_capacity` (dead when the form and pipeline go) | `lib/src/config/schema.rs:179` | few |
| lib `QueryInputConfig` | `lib/src/config/input.rs` | 189 |
| `ContinuousModelConfig`, `ContinuousModelEntry`, `AssignedContinuousModelConfig` | `lib/src/config/continuous_model.rs` | most of 157 |
| `RuntimeConfig.global_priority_queue_capacity` | `lib/src/config/runtime.rs:38`, `:86` | few |
| Public re-exports | `lib/src/lib.rs:347-349`, `lib/src/config.rs:20-37` | few |

Not part of the form, although they stand next to it: `QueryLanguage`, `QueryJoinConfig`, `QueryJoinKeyConfig`, `QueryResultConfig`, `RecoveryPolicy`, `default_instance_id`, `ContinuousModelRuntime` (same file as `ContinuousModelConfig`; its only use inside the crate is under `cfg(test)`, but it is exported). `drasi_contracts::QueryInputConfig` is a different type with the same name and stays.

### 1.2 Public methods and builders

| Item | Place | Size |
|---|---|---|
| `QueryConfigBuilder` (`doc(hidden)`) | `lib/src/builder.rs:1326-1587` | about 260 |
| `DrasiLibBuilder::with_priority_queue_capacity` | `lib/src/builder.rs:711` | few |
| `add_continuous_model_config` | `lib/src/lib_core/ops/continuous_model_ops.rs:64` | |
| `declare_query` (`pub(crate)`) | same file `:77` | |
| `add_continuous_model_with_handle` | same file `:128` | |
| `update_continuous_model_by_name` | same file `:170` | |
| `update_continuous_model_by_id` (`pub(crate)`) | same file `:194` | |
| `get_continuous_model_config_by_name`, `_by_id` (`cfg(test)`) | same file `:295`, `:314` | whole file 341 |
| `query_config_by_id` (`cfg(test)`) | `lib/src/lib_core/inspection.rs:108` | |
| `BuildWithQueries` (public, feature `test-support`) | `lib/src/test_support.rs:45-72` | 28 |
| `BuilderFixtures::build_with_queries` | `lib/src/test_fixtures/creation.rs:96-113` | 18 |

### 1.3 The run path

| Item | Place | Size |
|---|---|---|
| `AuthoringOperation::QueryUpdate`, `Queries` | `lib/src/management/runtime.rs:54`, `:61` | about 10 |
| their arms, `prepare_queries`, `graph_projection`, `updated_helpers`, a loop in `normalize_desired` | `lib/src/management/runtime/prepare.rs:214-300`, `:352-376`, `:885-951`, `:790-880`, `:80/269/448`, `:738` | about 300 |
| `refresh_query_inputs`, the `refresh` flag, `wait_updates` | `lib/src/management/runtime/handle.rs:283-308`, `:374` | about 60 |
| `query_assembly.rs` and its folder | `batch.rs` 293, `inputs.rs` 192, `update.rs` 227, `handles.rs` 129, parent 47 | 888 |
| `graph_query/update.rs` (`GraphQueryUpdate`, `graph_query_update_plan`) | `lib/src/graph/runtime/graph_query/` | 465 |
| `dependency` 165, `query_resource_changes` 250, `query_needs_stop` 43 | `graph_query/lifecycle.rs` | about 110 |
| `add_declared_query` 491, `update_query` 635, `start_queries` 643, `bind_query_input_subscriptions` 375, `register_query_factory` 359, `query_factory` 355, field `middleware` | `lib/src/graph/runtime.rs` | about 170 |
| `update_owned_query` | `lib/src/graph/runtime/configuration.rs:65` | about 60 |
| `query_observation_at` | `lib/src/graph/runtime/inspection.rs:293` | about 20 |
| `QueryInputDeclaration` | `lib/src/graph/runtime/managed.rs:8-55` | 48 |
| `GraphControl::with_dependency_refresh` and the hook that uses it | `lib/src/graph/engine/control.rs:89`, `lib/src/graph/runtime.rs:216` | about 25 |
| `ComponentHandle.lifecycle_members` | `lib/src/graph/engine/addition.rs:377`, `:386`, `:577`, `:662` | about 40 |
| a part of `declaration_waits` | `lib/src/graph/engine/controller/dependencies.rs:177-190` | 14 |
| `select_query_factory` | `lib/src/graph/engine/topology.rs:173` | 25 |

### 1.4 Inside the query module and the Host SDK

| Item | Place |
|---|---|
| `QueryDeclaration`, `QueryConfigurationSource for QueryConfig` | `lib/src/graph/query/configuration.rs:15`, `:24` |
| `QueryApi::with_graph_configuration` | `lib/src/graph/query/api.rs:281` |
| `QUERY_DECLARATION_FIELD`, `QueryFactoryNotRegistered`, `QueryConstruction.configuration`, `defer_build`, `edge_bootstrap` | `lib/src/graph/query/construction.rs:15`, `:19`, `:64`, `:183` |
| the `queryConfig` field and the `declaration` slot of the face; scope check of `QueryDeclaration` | `lib/src/graph/query.rs:257-270`, `:559-585` |
| `ConfigurationConstraint::assigned_query_identity` | `components/contracts/src/component/configuration_constraint.rs:208` (used only at `lib/src/graph/query.rs:270` and one contracts test, `:71`) |
| `configuration_for_update`, `declared_query`, `DeclaredQueries`, `DECLARATION_FIELD` | `components/host-sdk/src/plugins/factory/query.rs:62`, `:194`, `:205`, `:60` |
| the branch for a construction with a configuration | `components/host-sdk/src/plugins/proxy/binding.rs:440` |

### 1.5 What the given list missed

`BuildWithQueries` and its lib twin; `update_continuous_model_by_id`; the three `cfg(test)` config readers; lib `QueryInputConfig` as its own file; `QueryInputDeclaration`; `QueryDeclaration`; `graph_projection`; `updated_helpers`; the dependency-refresh hook; `lifecycle_members`; `assigned_query_identity`; `with_graph_configuration`; `wait_updates`; and the instance setting `priorityQueueCapacity`.

## 2. Form-only or shared

The definition path is: `add_continuous_model` / `apply` / `with_continuous_model` -> `AuthoringOperation::Definition(s)` -> `definition::compile*` -> `prepare_bound_batch` / `prepare_existing_batch` -> graph. It does not touch `Queries`, `prepare_queries`, `query_assembly` or the pipeline.

The form path is: `add_continuous_model_config` / `declare_query` -> `AuthoringOperation::Queries` -> `prepare_queries` -> `query_batch_with_context` -> `PipelineBuilder` -> face -> Host SDK `PluginQueryConstructor`.

A form query is known by its dependency `declaration`. Only `query_assembly/batch.rs` makes one. `query_declarations_at` (`batch.rs:9`) lists such queries, so every loop over it is empty for entries.

### 2.1 Form-only: can be deleted

| Item | Evidence |
|---|---|
| `lib_core/ops/continuous_model_ops.rs`, whole file | An entry goes through `DrasiLib::add_continuous_model` and `update_component`. The `Entry` arms here only forward to the definition path. |
| `query_assembly/batch.rs`, `update.rs`, `inputs.rs`, parent file | Only `prepare_queries`, the `QueryUpdate` arm and the refresh hook call them. Other callers only ask `query_declarations_at`, which is empty for entries. |
| `query_assembly/handles.rs:24` `start_query_handle` | Called at `runtime.rs:567` only for a query with a declaration. |
| `graph_query/update.rs` | Only caller is `prepare.rs:246`, in the `QueryUpdate` arm. It also handles pipeline queries. |
| `prepare_queries`, `graph_projection` | Only callers are the two form arms (`prepare.rs:352`, `:267`). |
| `start_queries` (`runtime.rs:643`) | An instance start calls it (`lib/src/graph/instance/ops.rs`, about line 241), but it loops only over `query_declarations_at`. **So the separate start of queries belongs in stage 1.** |
| `bind_query_input_subscriptions` (`runtime.rs:375`) | Called from shared `prepare_existing_batch` (`prepare.rs:1016`), but does nothing without a `declaration`. Delete the call too. |
| `lifecycle_members`, refresh hook, `declaration_waits` part, `QueryInputDeclaration`, `update_owned_query`, `wait_updates` | Set or reached only by the items above. |

### 2.2 Shared: must stay or must be rewritten first

| Item | Why it is shared | What to do |
|---|---|---|
| `graph_query_configuration_at` (`inspection.rs:243`) | An entry has no `queryConfig`, so it falls to `authored_query_configuration` (`lib/src/graph/engine/registry.rs:164`), then `ResolvedQueryConfig::into_assigned`. Callers: `snapshot.rs:61`, `runtime.rs:872`, `inspection.rs:649`. | **Rewrite first.** The callers need only the ID, the query text and the language. |
| `QueryConfig` family and lib `QueryInputConfig` | Kept alive by the row above, and by `QueryApi.config` (`api.rs:54`), of which only `config.id` is really used (`:94`, `:151`, `:175`, `:356`, `:395`). | Rewrite the reads, then delete. |
| `QueryApi::from_reader` | The Host SDK builds one for each query (`proxy/binding.rs:239`). | Keep, give it an ID in place of the config. |
| `query_configuration` (`configuration.rs:95`) and `QueryAuthoring::query_configuration` | Used by the two rows above. | Goes with them. |
| `GraphQuery.access`, `output_metrics` (`graph_query.rs`) | `DrasiLib::component_metrics` (`lib_core/api.rs:799-804`) -> `inspection.rs:144`. | Keep these two. The start, stop, status and config methods serve only test fixtures. |
| `Runtime::component_handle` (`query_assembly/handles.rs:9`) | `lib/src/graph/instance/ops.rs:129` and `runtime.rs:517` call it for any component. **It stands in a folder that looks deletable.** | Move out first. |
| `start_query` 52, `request_query_start` 95, `stop_query` 134, `query_members` 8 (`graph_query/lifecycle.rs`) | `start_component` (`runtime.rs:546-569`) and `stop_component` (`:613`) use them for every Continuous Query. Removal (`runtime/configuration.rs:344`) and state rebuild (`controller/event_loop.rs:810`) use `query_members`. | Leave for stage 4. Remove only the form branch, lines 119-131. |
| `resource_users` 178, `remove_unused_resources` 203 (same file) | `remove_owned_with` (`runtime/configuration.rs:306`) uses them for any component. | Keep, move to `configuration.rs`. |
| `merge` 61, `check_merge` 173 (`managed.rs`) | `prepare_existing_batch` and the initial build. | Keep. |
| `normalize_desired` (`prepare.rs:717-788`) | Runs for every change; one loop handles only specs with `queryConfig`. | Delete the loop. |
| `prepare_owned_resource_deletion` (`runtime/configuration.rs:129`) | `lib/src/management/runtime/driver.rs:833`, every apply. | Delete only its form filter. |
| `inventory` (`inspection.rs:320`), `graph_component_ids` 688, `stop_all` 813 | Used for every graph; their form loops are empty for entries. | Delete the loops. |
| The face, `ContinuousQueryFactory` (`graph/query.rs:234-690`) | An entry uses its merged `descriptor()` (`component_factory.rs:19-24`), `kind_capabilities`, `supports_state_reconstruction` and `query_configuration`. | Plan step 1.5. |
| `drasi.source/query-scheduled` (`graph/query/scheduling.rs`, 352) | Mostly pipeline. But `definition/compile/generated.rs` makes one for any kind that declares a `scheduling` slot (`compile/slots.rs:717`). The query kind does not publish that slot. The only declared user I found is a compile test (`compile/tests.rs:486`). | Delete the compile branch with it. |
| `QuerySchedulingResource` | Host SDK processing uses it (`processing/binding.rs:189-202`, `processing/progress.rs:90`, `:373`). | Check separately from the helper source. |

One difference already present: an entry's start goes through `start_query`, which does not do the retry of a failed creation that the general branch of `start_component` does.

## 3. Callers

Counts are "tests that use it / tests in the file". A script followed helper functions inside one file, so a count can be off by one or two. **The plan counts whole files: 337 tests in lib/src. The tests that really use the form are about 185.**

### 3.1 Non-test code in lib/src outside the form

`test_support.rs`, `lib_core/inspection.rs`, `lib_core/api.rs` (`component_metrics`), `graph/runtime/{snapshot,inspection}.rs`, `graph/engine/{registry,addition}.rs`, `graph/engine/controller/{dependencies,event_loop}.rs`, `management/runtime/{prepare,handle}.rs`. All are covered in section 2. No public feature other than the form itself needs the form.

### 3.2 Unit tests in lib/src

| File | Tests | Used for |
|---|---|---|
| `builder/tests.rs` | 21/31 | about 15 test `QueryConfigBuilder` itself: delete. The rest test stores and builder queries. |
| `config/tests.rs` | 18/30 | the form's serde and checks: delete |
| `config/recovery.rs` | 1/4 | the form's field |
| `graph/query/tests.rs` | 24/24 | the hash of a form config: delete, after a check that the query plugin has its own fingerprint tests |
| `graph/query/configuration.rs` | 3/4 | the borrowed view of a form config |
| `lib_core/ops/continuous_model_ops/tests.rs` | 13/15 | the form's own methods; waiting and rename cases have value as entries |
| `lib_core/ops/graph_ops/tests.rs` | 6/8 | a query as a graph member |
| `lib_core/tests.rs` | 14/20 | snapshots of the configuration; one pipeline use at line 488 |
| `lib_core/tests/lifecycle_events.rs` | 6/14 | a query as a graph member |
| `lib_core/inspection/tests.rs` | 5/16 | a query as a graph member |
| `queries/tests.rs` | 23/23 | life cycle, syntax, history |
| `queries/tests/joins.rs` | 7/7 | joins |
| `graph/runtime/tests.rs` | 20/41 | graph rules, waits, cleanup, stores |
| `graph/runtime/tests/lifecycle.rs` | 12/40 | start, stop, many queries |
| `graph/runtime/tests/output_catalogue.rs` | 9/24 | outputs, replay, persistent queries |
| `graph/runtime/tests/source_schema.rs` | 1/23 | schema report |
| `graph/pipe/ranked/tests.rs` | 1/8 | goes with the ranked queue |
| `test_fixtures/runtime_behavior.rs` | 1/4 | scheduled results |

These tests use the in-process test query through `with_test_query_factory`. Its kind is `drasi.continuous-model/test-query` (`fixture.rs:2045`), not `drasi.continuous-model/query`. An entry written with `Query::cypher` names the real kind, so the tests cannot move by a change of the call alone. See step 4 in section 7.

`queries/label_extractor.rs` is a false hit. It has its own `DefaultQueryConfig`.

### 3.3 lib/tests

| File | Tests | Used for |
|---|---|---|
| `fixtures/query_semantics.rs` | helper | `QueryConfig` as a case description (about line 310) for hand-built graphs |
| `management/instance.rs` | 1/11 | line 780: a query with a missing store fails creation. An entry is refused earlier. |
| `management/component_creation_identity.rs` | 1/11 | lines 1000-1021: serde rules of the form's types: delete that part |
| `management/configuration_batch_identity.rs` | 1/6 | line 552: pipeline, two queries sharing an outlet |
| `observability/metrics_e2e.rs` | 2/4 | a query that waits for a missing input |
| `queries/aggregate_snapshot_e2e.rs` | 3/5 | pipeline, joins, inputs by ID |
| `queries/pipeline_assembly.rs` | 1/1 | tests the pipeline: delete |
| `queries/query_factory_registration.rs` | 2/2 | tests the form's "factory not registered" error: delete |
| `queries/plugin_set.rs` | 1/5 | `with_plugins` gives the factory to a form query: delete that test (the others use entries) |
| `queries/query_configuration.rs` | 3/3 | the config as a holder of joins and middleware |
| `queries/query_input_ports.rs` | 4/4 | ports by name, result labels, failure texts |
| `queries/query_output_wipe_e2e.rs` | 3/6 | delete and recreate a persistent query (G2) |
| `recovery/bootstrap_failure_e2e.rs` | 8/9 | failing and gated bootstrap; two pipelines (`:111`, `:500`) |
| `transactions/source_transactions.rs` | 1/7 | line 664: only to get execution settings |

About 31 tests. `lib/tests/support/runtime.rs` and `support/query/mod.rs:35` only name the methods.

### 3.4 lib-integration-tests

| File | Tests | Used for |
|---|---|---|
| `application_host.rs` | 8/8 | pipeline at 128, 699, 978, 1401, 1429, 1437, 1557; caller-chosen IDs; a custom snapshot object; a custom store; `update_continuous_model_by_name`; the "cannot change live inputs" refusal (about line 497); the helper source |
| `runtime_flavor_tests.rs` | 2/8 | line 192: stops the form's helper components. An entry has none, so the subject goes: delete. |
| `source_query_reaction_e2e.rs` | 2/3 | line 88: a query declared before its source, awaited with its handle |
| `transaction_query/reliability.rs` | 2/2 | line 10: the config as a holder of joins |

`qos/replay/shared.rs:696` forwards `query_authoring`.

### 3.5 components (without legacy)

| File | Tests | Used for |
|---|---|---|
| `host-sdk/tests/plugin_pipeline/sqlite_bootstrap.rs` | 1/3 | pipeline at 348, a named bootstrap provider |
| `host-sdk/tests/query_plugin/durable/plain.rs` | 2/11 | pipeline at 525, a store with non-atomic publication |
| `host-sdk/tests/query_plugin/durable/memory_restart.rs` | 2/4 | pipeline at 104 |
| `host-sdk/tests/network_loopback/grpc_family.rs` | 1/7 | pipeline at 601 |
| `host-sdk/tests/network_loopback/http_family.rs` | 1/6 | pipeline at 560 |
| `host-sdk/src/plugins/factory/query.rs` | 6/6 | unit tests of the form's Host SDK side |

Many other suites call `query_factory()`. That is the factory of the kind, not the form. `components/continuous-models/query/src/lib.rs:52` has only a doc comment. `components/plugin-sdk/src/metadata.rs`, the state-store scenario tests and shared-tests use other types with similar names.

### 3.6 The rest

- **examples/**: no use. They call `query_factory()` only.
- **lib/benches**: no use (`core_workload.rs:586` is `query_factory()`).
- **query-perf, shared-tests, core, middleware**: no use.
- **lib/docs/developer-guide/stockroom/src/main.rs:750-766**: `add_continuous_model_with_handle`. **This is the only caller that is not a test.** The guide's text quotes it (anchor `late-query`).
- **xtask/src/bin/runtime-architecture/report.rs**: names the types in lists at 2029-2106 and 2585-2621, and `PipelineBuilder` at 2651. The generated files `lib/docs/runtime-architecture.*` follow from it.
- **Documents**: `lib/AGENTS.md` lines 68, 107, 118, 119, and `docs/reference/{settings,api,errors,capabilities,test-controls,plugin-interface}.md`, `docs/glossary.md`, `docs/identifiers.md`.

## 4. The gaps

### 4.1 What callers do, and the entry for it

| What a caller does | With an entry | Today? |
|---|---|---|
| Text, language | `Query::cypher(text)`, `Query::gql(text)` | yes |
| Input by name, with a port | `.input("plugin")`, `.input("plugin.data")` | yes |
| Input by ID | not possible: `from` takes a name | not needed: every caller's producer has a name |
| Several inputs, per-input middleware pipeline | `.input_pipeline(..)`, `.input_with(..)` | yes |
| Joins | `.joins(..)` | yes |
| Middleware | `.middleware(..)` | yes |
| Result label | `.result_label(..)` | yes |
| Bootstrap off | `.bootstrap(false)`; for one input, `initialState` | yes |
| Named bootstrap provider | `.bootstrap_provider(name)` and a `bootstrapProviders` entry | yes |
| Bootstrap from an object in the program | an application bootstrap provider component | in part, G3 |
| Bootstrap timeout | none | the form no longer reads the field: delete |
| Recovery policy | `.recovery(..)` | yes; no caller of the form's method outside unit tests was found |
| Outbox size | `.outbox_capacity(n)` | yes. The form changes 0 to 1; an entry refuses 0. |
| Auto-start | `.auto_start(false)` | yes |
| Fixed ID | `.id(..)` with `with_allow_external_component_ids(true)` | yes |
| Named store | `with_state_store(name, store)`, a `stateStores` entry of kind `drasi.state-store/application`, and `.state_store(name)` | yes. `query_output_wipe_e2e.rs` does it with `declare_application_store`. |
| Store written inline (`StateStoreRef::Inline`) | a `stateStores` entry | yes; no caller outside unit tests |
| Default store of the program | `with_default_state_store` | **no, G1** |
| Queue capacity of a query | per input: `.input_with(..)` with `pipe.capacity` | yes, per input only |
| Queue capacity of the instance | `defaults.pipeCapacity` (default 32) | yes; `with_priority_queue_capacity` is read only by the form and pipeline |
| Dispatch settings | the form has none | nothing to do |
| Returned handle | `graph_control()?.component_handle_by_name(&name)?` (`lib/src/graph/engine/addition.rs:852`), then `wait_created` or `wait_started`; or `core.settled(revision)` | yes |
| Query declared before its source | the entry waits by name (`definition/compile.rs:399`) | yes |
| Update | `core.update_component(name, edit)` or `apply(Request::merge(..))` | yes, G4 |
| Read results | neither gives a view; `add_results_view(name, inputs)` (`lib_core/api.rs:277`) | yes |
| Test clock | `with_continuous_model_test_control_by_name` | yes; the existing tests of the clock use entries |

The Stockroom call becomes:

```rust
core.add_continuous_model("low-stock-count",
    Query::cypher("MATCH (r:Result) RETURN count(r) AS items")
        .input("low-stock")
        .bootstrap(bootstrap)).await?;
let query = core.graph_control()?.component_handle_by_name(&name)?;
```

`register_query_factory` there also goes, if the kind is registered with the builder.

### 4.2 No caller needs it: delete

Input by ID; inline store; one shared queue for all inputs and its capacity; bootstrap timeout; the instance setting `priorityQueueCapacity`; an add that fails with `QueryFactoryNotRegistered`; the helper components of a query and their stop.

### 4.3 Needs a decision or work

**G1. `DrasiLibBuilder::with_default_state_store` has no effect on entries.** It sets only the default inside `StateStores` (`builder.rs:808`, `:1227`). That default is read by `resolve` and `selected`, which only the form and pipeline call (`batch.rs:94`, `:248`; `pipeline.rs:391`, `:660`). The definition compiler reads only the definition's `defaults.stateStore`, else `memory` (`definition/compile.rs:1262-1279`). So a program that calls this public method and declares queries as entries gets memory stores, with no error. This is so today, and it is a silent loss of durability. The callers are unit tests only (`builder/tests.rs:365`, `graph/runtime/tests.rs:1812`, `:1901`, `:2029`, `:2971`). Two ways out: the builder writes `defaults.stateStore` and the `application` store entry into its definition, or the method is deleted. The place is `lib/src/builder.rs`, about 985-1015. When the form goes, the method does nothing at all, so this must be settled in the same stage.

**G2. Delete and recreate a persistent query.** The comment at `query_output_wipe_e2e.rs:296-302` says that the removal of the only user of an entry's persistent store needs a stopped instance, the `retire` directive and the removal of the store entry. The form allows it on a running instance. Two tests depend on the form for this. No entry field is missing. It is a question of behaviour: the tests must follow the `retire` route, or the rule must change. Their supplied source cannot be built again after a stop, so the fixture must change too.

**G3. A program's own snapshot object as the bootstrap of a query** (`PipelineBuilder::query_bootstrap`), and a store with chosen publication (`query_provider`). Callers: `application_host.rs`, `bootstrap_failure_e2e.rs`, `plain.rs`. The entry route is a bootstrap provider component (`lib/src/application/` has one for programs, or `with_components`) and an application store with `publication`. I did not find a test that does exactly this with an entry, so try it first in the step that moves `application_host.rs`.

**G4. An update that changes inputs.** The form refuses it once the query has state ("cannot change live inputs", `graph_query/update.rs:87`). An entry can be updated with other inputs. The assertion in `application_host.rs` (about 497-503) must be rewritten to the entry's rule.

**G5. A missing store.** The form keeps a failed query; an entry is refused before anything is added. `management/instance.rs:775-815` needs another way to make a creation fail (a store that returns an error), or it goes.

**G6. Order across inputs.** The form's ranked queue orders records of several inputs by time. An entry takes them as they arrive, or by `inputMerge: eventTime`. The plan replaces this in stage 5. No test outside `ranked/tests.rs` was seen to assert it, but this was not checked test by test.

**No field has to be added to the entry for any caller found.**

## 5. The two builders side by side

| `QueryConfigBuilder` (`lib/src/builder.rs`) | `Query` (`lib/src/builder/query.rs`) |
|---|---|
| `cypher(name)` 1369, `query(text)` 1422 | `cypher(text)`; the name goes to `add_continuous_model` |
| `gql(name)` 1391 | `gql(text)` |
| `with_id` 1416 | `id` |
| `with_input_by_name` 1434 | `input("name")` |
| `with_input_port_by_name` 1447 | `input("name.port")` |
| `with_input_by_id` 1442, `with_input_port_by_id` 1454, `with_input_pipeline_by_id` 1476 | none, not needed |
| `with_input_pipeline_by_name` 1464 | `input_pipeline` |
| `with_input` 1481 | `input_with` |
| `with_result_label` 1487 | `result_label` |
| `with_middleware` 1493 (one each call) | `middleware` |
| `auto_start` 1499 | `auto_start` |
| `with_joins` 1505 | `joins` |
| `enable_bootstrap` 1511 | `bootstrap(bool)` |
| `with_bootstrap_provider` 1520 | `bootstrap_provider(name)` |
| `with_priority_queue_capacity` 1526 | none; `input_with` with `pipe.capacity` |
| `with_state_store(StateStoreRef)` 1534 | `state_store(name)` |
| `with_recovery_policy` 1542 | `recovery` |
| `with_outbox_capacity` 1550 | `outbox_capacity` |
| `with_bootstrap_timeout_ms` 1558 | none; the setting is dead |
| `build` 1565 | none; `Query` becomes an `Entry` with `IntoEntry` |
| none | `setting(name, value)` for any setting of the plugin, such as `sourceTransactions` |

## 6. The stored copy `queryConfig`

**Who writes it.** `graph/query/pipeline.rs:779`, for every form and pipeline query. `query_assembly/batch.rs:187`, for a query that waits or failed. The test query's fixture, `fixture.rs:1497`. An entry never has it.

**Who reads it.**

| Reader | What it uses |
|---|---|
| `graph/runtime/inspection.rs:263` | the whole config, if present; else the read path of an entry |
| `graph/runtime.rs:396` | the IDs of the inputs |
| `graph/runtime/graph_query/update.rs:54` | the whole original config, to compare |
| `management/runtime/prepare.rs:738` | only that it is present |
| `query_assembly/inputs.rs:99` | only that it is present |
| `graph/query/construction.rs:184` | the config, `defer_build`, `edge_bootstrap` |
| `graph/query.rs:257-270` | the schema field and its identity check |
| `components/host-sdk/src/plugins/factory/query.rs:71` | bootstrap switch, provider and each input's initial state, to derive the plugin's `bootstrap` setting; then it removes the field |
| `graph/runtime/tests.rs:1242` and Host SDK unit tests | assertions |

**How an entry's query is built without it.** The compiler writes the plugin's own settings and fills in the derived `inputs` and `stream`. It binds the `processing` dependency. The Host SDK skips the declared-query route when `processing` is bound (`factory/query.rs:194`).

**What breaks if it goes.** Nothing of an entry. All other readers are form, pipeline or test-query code, or fall through to the entry's path. When the form, the pipeline and the test query are gone, no writer is left.

**This matters for the owner.** Step 1.8 waits for his word, because he left the copy as it was on 2026-12-26. But steps 1.3, 1.4 and 1.6 remove every writer. So ask him before the last of those, not after. Configurations already stored on disk with this field will no longer load; no adapter is the rule.

## 7. Proposed order of deletion

Sizes are my estimates. "Moved" lines do not count to the plan's limit. After each step the workspace must build, with the oracle that the plan names for the step.

**Step 1. Free the shared reads. About 150-250 lines. 90 minutes.**
Files: `graph/runtime/{inspection,snapshot,graph_query}.rs`, `graph/query/api.rs`, `graph/engine/registry.rs`, `host-sdk/src/plugins/proxy/binding.rs`. Read only ID, text and language. Move `component_handle`, `resource_users` and `remove_unused_resources` out. The form still works.
Done: `rg -n 'AssignedQueryConfig|ResolvedQueryConfig' lib/src/graph/runtime/snapshot.rs lib/src/graph/runtime/graph_query.rs lib/src/graph/query/api.rs` prints nothing. Tests: schema report, `component_metrics`, `graph()` metadata, `metrics_e2e`.

**Step 2. Settle G1 and move the callers outside lib/src. Five steps, each up to 90 minutes.**
- 2a. Stockroom, `source_query_reaction_e2e`, `reliability`, `runtime_flavor_tests` (delete two tests), `metrics_e2e`, `instance`, `component_creation_identity`, `plugin_set`, `query_factory_registration` (delete), `pipeline_assembly` (delete).
- 2b. `query_input_ports`, `query_configuration`, `source_transactions`, `query_semantics.rs`, `configuration_batch_identity`, `aggregate_snapshot_e2e`.
- 2c. `bootstrap_failure_e2e` and `query_output_wipe_e2e` (G2, G3).
- 2d. The five Host SDK test files.
- 2e. `application_host.rs`. **This one may not fit in 90 minutes.** It is one file of more than 1,500 lines, all 8 tests share the helper `query_with_provider` (from line 116), and it uses each pipeline gap. Split it by test: add an entry helper beside the old one, move some tests, then delete the old helper.

Done: `rg -n 'QueryConfigBuilder|QueryConfig\b|build_with_queries|add_continuous_model_config|add_continuous_model_with_handle|update_continuous_model_by_name|\.pipeline\(\)' -t rust lib/tests lib-integration-tests components examples lib/docs -g '!legacy'` prints only other types with similar names, and the Host SDK's own `factory/`.

**Step 3. Delete the unit tests that test the form itself. About 90 minutes, mostly deletion.**
`builder/tests.rs` (about 15 tests), `config/tests.rs` (18), `graph/query/tests.rs` (24), `graph/query/configuration.rs` (3), parts of `continuous_model_ops/tests.rs`. For each test, write the name of the test that covers the same rule for an entry, or that the rule is gone.

**Step 4. Move the other unit tests. About 115-120 tests. Cannot be one step.**
They run the test query (plan step 1.6) through the form. Two ways:
- Give the test query a way to be an entry of kind `drasi.continuous-model/test-query`. Then the call changes, not the test. The fixture dies later. Not proven to work: the face must publish what the compiler needs for that kind.
- Move them to `lib/tests` with the real plugin. lib/src cannot depend on the plugin. But these tests read private state, and many may lose their subject.

Start with a 90-minute trial of the first way on `queries/tests.rs` (23 tests, one helper `add_query`). Then one step each: `queries/tests*` (30), `graph/runtime/tests.rs` (20), `graph/runtime/tests/*` (22), `lib_core/*` (31 plus what is left of `continuous_model_ops/tests.rs`), `builder/tests.rs` and `runtime_behavior.rs`.
**So plan step 1.6 is partly a precondition of 1.3, not a later step.**

**Step 5. Delete the public form. About 900 lines, nearly all deletion.**
`continuous_model_ops.rs`, `QueryConfigBuilder`, `BuildWithQueries` and its twin, `config/continuous_model.rs` (keep or drop `ContinuousModelRuntime`), `DrasiLibConfig.continuous_models`, the re-exports of the names that go.
Done: `rg -n 'QueryConfigBuilder|ContinuousModelConfig|ContinuousModelEntry|BuildWithQueries|declare_query|add_continuous_model_config' -t rust lib components/host-sdk` prints nothing.

**Step 6. Delete the form's run path. About 2,000 lines, all deletion except small edits. Up to 90 minutes, or split at the arrow.**
`AuthoringOperation::Queries` and `QueryUpdate`, `prepare_queries`, `graph_projection`, `graph_query/update.rs` -> `query_assembly/`, `start_queries`, `bind_query_input_subscriptions`, the refresh hook, `lifecycle_members`, `QueryInputDeclaration`, the `declaration` part of the waits, the empty loops.
Done: `rg -n 'query_declarations_at|start_queries|prepare_queries|QueryUpdate|lifecycle_members|refresh_query_inputs' lib/src` prints nothing. Tests: life cycle, removal, instance start and stop.

**Step 7. Delete the pipeline, the ranked queue and the helper source** (plan 1.4). About 1,700 lines: `graph/query/pipeline.rs` 820, `scheduling.rs` 352 with its tests 377, the ranked queue, `DrasiLib::pipeline()`, the compile branch for a `scheduling` slot, and the references in `management/pruning.rs:277`, `graph/bootstrap.rs:98-136` and `management/runtime/apply.rs:612`. Also the dead setting `priorityQueueCapacity` and `StateStoreRef`, `StateStoreSpec` if G1 leaves them without a user.
Done: `rg -n 'PipelineBuilder|QUERY_SCHEDULED_HELPER|priority_queue_capacity|priorityQueueCapacity' -t rust lib components/host-sdk lib-integration-tests` prints nothing.

**Step 8. Delete the face and the types** (plan 1.5 and 1.8). The owner's word on `queryConfig` is needed before this. `QueryConfig`, `AssignedQueryConfig`, `ResolvedQueryConfig`, `QuerySettings`, lib `QueryInputConfig`, `QueryAuthoring`, `QueryDeclaration`, `QUERY_DECLARATION_FIELD`, `assigned_query_identity`, and in the Host SDK `declared_query`, `configuration_for_update`, `DeclaredQueries` and their 6 tests. The test query must be gone by now, because it is a face.
Done: `rg -n 'queryConfig|QUERY_DECLARATION_FIELD|QueryConfigurationSource|\bQueryConfig\b|ResolvedQueryConfig|AssignedQueryConfig' -t rust lib components/host-sdk components/contracts/src xtask` prints nothing.

In the steps that remove a name, also change `xtask/src/bin/runtime-architecture/report.rs` and `lib/AGENTS.md`, or the architecture check will fail.

Why the plan's order does not work as written: 1.3 before 1.4 fails because `PipelineBuilder::query` takes `AssignedQueryConfig` (`pipeline.rs:288`) and 11 test files call it. 1.3 before 1.6 fails because the unit tests that need the test query reach it through the form.

## 8. What reading could not confirm

1. Whether the test query can be an entry of a definition (step 4). This is the largest unknown for the time needed.
2. Whether an entry can do exactly what `query_bootstrap` and `query_provider` do in `application_host.rs` (G3).
3. G1 was followed in the code, not run. A five-line test would prove it.
4. G2 rests on the comment in the test and on `management/transitions.rs`. I did not follow the whole `retire` route.
5. Whether any real plugin kind declares a `scheduling` slot. I found none in `components/`, but a slot could be declared under another name.
6. Whether a test relies on the ranked order without saying so (G6). Tests that move and then fail only sometimes are the sign.
7. Whether the plugin's own fingerprint tests cover the 24 hash tests of `graph/query/tests.rs`.
8. The test counts come from a script that reads text. They are good to within a few.
9. All line estimates in section 7, and the times.
10. Drasi Server and other repositories were not searched. They may use `QueryConfig` through the public exports.
