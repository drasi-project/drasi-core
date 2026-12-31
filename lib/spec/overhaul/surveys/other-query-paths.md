# Survey: every path to a Continuous Query other than a definition entry

Read from `drasi-core` at `839af5104` (branch main-cg), 2026-12-30. By reading only: nothing was built, run or tested.

How to read the numbers. A count is `occurrences (files)` of the name in tracked `.rs` files, without `components/legacy`. Areas: **src** = `lib/src` without tests; **src-test** = tests in `lib/src`; the rest are folder names. "Tests that reach it" comes from a script that follows function names in each test program. It is an estimate, good to about 10 percent. An area that is not named has no hit. No name below has a hit in `shared-tests` or `query-perf`.

"Definition query" = a query declared as an entry of a graph definition. "The form" = `QueryConfig` (the other survey).

## Short answer

| Item | Reached by a definition query at run time? | Delete? |
| --- | --- | --- |
| a. Pipeline builder | No | Yes, after the form (the form is built with it) |
| b. Ranked queue | No | Yes, after a |
| c. Helper source for delayed work | No | Yes, after a, the test query and the proxy branches |
| d. Wrapper factory | **Partly.** It does not build the query, but its metadata replaces the plugin's own | Yes, with care |
| e. Trait `queries::Query` | Yes, through `output_metrics` only | Yes, after one small change |
| f. `start_query`, `stop_query`, `query_members` | **Yes.** `start_queries`: no | Yes, but behaviour changes a little |
| g. Input order | No ranked queue; arrival order | Nothing to delete |
| h. `ContinuousModelTestControl` | Yes, through its own path | Keep; delete the form's branch |
| i. Queries built by hand in tests | - | About 290 tests use the wrapper; most work of the stage |
| j. Output metrics, `ResultsView` | Yes | Keep |

## a. Pipeline builder

**Defined**: `DrasiLib::pipeline` at `lib/src/graph/instance/ops.rs:226`. `PipelineBuilder` in `lib/src/graph/query/pipeline.rs` (820 lines), `new` at `:202`.

**Callers of `.pipeline(`** (20 calls, about 31 tests):

| Area | Calls | Where |
| --- | --- | --- |
| src-test | 1 | `lib/src/lib_core/tests.rs:488` (a helper; about 8 tests) |
| lib/tests | 7 (5) | `management/configuration_batch_identity.rs:552`; `queries/aggregate_snapshot_e2e.rs:105`; `queries/pipeline_assembly.rs:97`; `queries/query_factory_registration.rs:33,54`; `recovery/bootstrap_failure_e2e.rs:111,500` |
| lib-integration-tests | 7 (1) | `tests/application_host.rs:128,699,978,1401,1429,1437,1557` |
| components (host-sdk tests) | 5 (5) | `network_loopback/grpc_family.rs:601`, `http_family.rs:560`; `plugin_pipeline/sqlite_bootstrap.rs:348`; `query_plugin/durable/memory_restart.rs:104`, `plain.rs:525` |
| examples, benches, xtask | 0 | xtask names the type in a report: `xtask/src/bin/runtime-architecture/report.rs:2651` |

`PipelineBuilder` as a name: src 14 (10), src-test 1 (`lib/src/graph/runtime/tests.rs:2121`), xtask 1.

**From a definition query?** No. The chain is `Compiler` (`lib/src/definition/compile.rs`) -> a specification with the slot `processing` -> `PluginComponentFactory::create`. No step names `PipelineBuilder`.

**The form uses it.** `lib/src/graph/runtime/query_assembly/batch.rs` builds each form query with it. The form also uses its associated functions `seed_relationship`, `pending_graph_endpoint` and `index_resource_id` (`lib/src/graph/runtime/inspection.rs:337`). So it cannot go before the form.

**What each caller uses instead**: `with_definition*` or `apply(Request::merge(..))` with a query entry. A test with a bootstrap object uses an application bootstrap provider entry (`lib/src/application/bootstrap.rs`). A test with a store object uses `with_state_store(name, store)` and `kind: drasi.state-store/application`.

**Watch**: `pipeline.rs` also holds the private `MemoryQueryProvider` (memory indexes, no-op sessions). I found no use of it by the definition path, which takes its store from `components/host-sdk/src/management.rs:1254-1340` and `management/memory.rs`.

**Risk**: low for the product, medium for the tests.

## b. Ranked input queue

**Defined**: `lib/src/graph/pipe/ranked.rs` (482 lines) and `ranked/tests.rs` (603); `lib/src/graph/pipe/ordered_heap.rs` (199). Only the ranked queue uses `OrderedHeap` (`pipe.rs:20`, `ranked.rs:58,69`).

**The variant**: `DesiredPipe::Ranked` at `lib/src/graph/engine/topology.rs:57`. Its arms (15 in 9 files):

- `lib/src/definition/export.rs:1109` (writes only the capacity; the order is lost in the export)
- `lib/src/graph/engine/controller/wiring.rs:80,136,209,301`
- `lib/src/graph/engine/recovery.rs:85,88`
- `lib/src/graph/inspection.rs:424`, `lib/src/graph/inspection/entities.rs:619`
- `lib/src/graph/query/pipeline.rs:517`
- `lib/src/graph/runtime/graph_query/update.rs:137,183`, `lib/src/graph/runtime/query_assembly/update.rs:64,85`

**Names**: `RankedInputQueue` src 14 (3), src-test 10 (2), lib/tests 3 (`graph/foundations.rs:548`, `observability/graph_observability.rs:1470`, `support/pipe_profiles.rs:102`), lib-integration-tests 1 (`reliability_ordering.rs:127`). `RankedInputPipeConfig` src 8 (4), src-test 6 (2), lib/tests 2, lib-integration-tests 1 (`reliability_ordering.rs:173`).

**In a definition**: no `PipeKind` or `PipeEntry` value stands for it. An author cannot ask for it.

**The capability** `PipeCapability::RankedEventOrder` / `Capability::RankedEventOrder`: `components/contracts/src/component/capability.rs:75,135,172,202,224`; `definition/entries.rs:268`; `graph/ports.rs:52,437`; `lib/src/definition/compile.rs:2296`; `compile/generated.rs:94` (refuses a kind that needs it); `lib/src/graph/engine/validation.rs:99`; `pipe/ranked.rs:224`. Tests: `foundations.rs:21,90`, `middleware_recovery.rs:1205`, `capability/tests.rs:67`. I found no plugin that requires it. After the queue goes, nothing provides it. It is a serialized word (`rankedEventOrder`), so the published capability list changes.

**Metrics**: I found no ranked type of its own in `lib/src/observability`. The queue reports through the shared queue series; `inspection.rs:424` only gives it the label `"Ranked"`.

**From a definition query?** No. The only product code that makes a ranked pipe is `pipeline.rs:517,574`. The definition compiler makes bounded, byte-bounded, broadcast, QoS and retained pipes.

**The setting that only it uses**: `priorityQueueCapacity`: `DrasiLibBuilder::with_priority_queue_capacity` (`lib/src/builder.rs:711`), the config fields (`lib/src/config/schema.rs:179,259`, `config/runtime.rs:38`), `graph/query/configuration.rs`. It ends in `PipelineBuilder`. After the deletion it does nothing, so it goes too. Tests: `builder/tests.rs` 14, `config/tests.rs` 13. `xtask/.../report.rs:2076` names it. **The form survey may not list it for the builder and the instance.**

**Risk**: low. The four outside tests test the queue itself: delete them, or change `reliability_ordering.rs` to `inputMerge: eventTime`.

## c. Helper source for delayed work

**Defined**: `lib/src/graph/query/scheduling.rs` (352 lines) and its tests (377). `QUERY_SCHEDULED_KIND` at `:268`.

**Names**: `QueryScheduledSource` src 7 (2), src-test 2, lib/tests 1 (`query_responsiveness.rs:245`). `QueryScheduledSourceFactory` src 12 (9), lib/tests 1 (`query_input_ports.rs:558`). `QuerySchedulingResource` src 14 (6), src-test 3, lib/tests 3 (`query_responsiveness.rs:222`, `plugin_query.rs:19,53`), components 4 (`host-sdk/src/plugins/processing/binding.rs:189,202`, `progress.rs:90,373`).

**Other places that know it**:
- kind: `lib/src/definition/compile.rs:80`, `lib/src/graph.rs:337`, `runtime/inspection.rs:138`, `management/findings.rs:127`, `component/factories.rs:36` (standard registry)
- helper name: `compile/generated.rs:110`, `graph.rs:248`, `graph/bootstrap.rs:99,136`, `query/pipeline.rs:529`, `management/pruning.rs:277`
- `own_helpers` in `lib/src/management/runtime/apply.rs:610-640`
- resource entry: `components/contracts/src/resources.rs:241` (`ResourceEntry::Scheduling`), `compile/generated.rs:17,124`, `compile/slots.rs:87,718-731`, `management/runtime.rs:303-318`

### How a definition query does its delayed work today

It uses the wakeup source of its own component. There is no helper source and no `scheduling` resource.

1. The plugin SDK keeps the time of the next due work with the committed state: `CommittedSchedule` and `FutureWakeup` in `components/contracts/src/graph/scheduling.rs:145-255`.
2. `PluginWakeups::wakeup_source` in `components/plugin-sdk/src/continuous_model/component.rs:449` gives it to the Host.
3. The Host proxy returns it as a `PluginWakeup`: `components/host-sdk/src/plugins/proxy/roles.rs:156-176` and `:368`.
4. The node loop of DrasiLib waits for the wakeup and the inputs together: `run_node` in `lib/src/graph/engine/processing.rs` (`ModelCall::Wakeup`).
5. The wakeup calls `on_wakeup` (`roles.rs:177`), then the SDK's `on_wakeup` in its `engine.rs:1180`. That runs the due work in one transaction.

Proof: `lib/tests/queries/query_definition_wakeup.rs` asserts that there is no scheduled source and no `scheduling` dependency (`:81`). While work is due later, `FutureWakeup::wait` looks at the deadline at least every 25 ms. That is polling.

### A branch the plan does not list

The definition **compiler** can also generate a `query-scheduled` source, for any factory that declares a `scheduling` slot: `compile/generated.rs` (`scheduled_source`), `compile/slots.rs:87,718`, `Compiler.scheduled` in `compile.rs:1034`, and `ManagedResource` for `scheduling` in `management/runtime.rs:303-318`. No shipped kind declares that slot. Only a test factory does (`compile/tests.rs:486`, with `compile/tests/generated.rs:26,86` and `management/change/tests/scenarios.rs:1953-1959`). So it is dead for a host, and it must go in the same step.

**From a definition query?** No.

**Risk**: medium. `QuerySchedulingResource` is also the clock and the test-control carrier of a wrapper-built query (`ProgressClock::Query`, `progress.rs:88-93,371-420`).

## d. Wrapper factory

**Defined**

| Name | Where |
| --- | --- |
| `ContinuousQueryFactory` | `lib/src/graph/query.rs:236`, `with_constructor` `:401` (file: 731 lines) |
| `QueryAuthoring`, `QueryConstruction`, `QueryConstructor` | `lib/src/graph/query/construction.rs:22,49,84` (218 lines) |
| `with_query_factory` | `lib/src/builder.rs:467` |
| `register_query_factory` | `lib/src/graph/instance/ops.rs`, `lib/src/graph/runtime.rs` |
| `PluginLibrary::query_factory`, `select_query_factory` | `components/host-sdk/src/plugins/factory/query.rs:37,12` (605 lines, tests from `:346`) |
| `PluginQueryConstructor`, `bind_query_authoring`, `declared_query`, `DeclaredQueries` | same file `:45,140,196,208` |
| `PluginRegistry::query_factory` | `components/host-sdk/src/plugin_registry.rs` |
| `PluginSet::query_factory` | `lib/src/builder/plugins.rs` |

**Counts**

| Name | src | src-test | lib/tests | lib-int. | components | comp. tests | examples | benches |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `query_factory(` | 11 (8) | 1 | 25 (14) | 11 (9) | 4 (2) | 75 (29) | 8 (4) | 1 |
| `with_query_factory` | 6 (4) | 2 | 2 | 0 | 0 | 5 (2) | 0 | 0 |
| `register_query_factory` | 5 (3) | 4 (2) | 0 | 0 | 0 | 0 | 0 | 0 |
| `query_authoring` | 19 (11) | 0 | 0 | 2 (1) | 20 (5) | 8 (2) | 0 | 0 |

About 150 tests reach `query_factory()`. Most use it only to say "give me the component factory of the query plugin". They need a plain accessor by kind in its place.

### Which object builds a definition query

The **same** `PluginComponentFactory` object that is registered under the kind. Its `create` first asks `declared_query(spec)`. That is `None` when the specification binds `processing`. The definition compiler always binds `processing`. So `create` goes to the plugin's own path (`self.construct`). `ContinuousQueryFactory::create` is not called.

**But the wrapper still changes what the factory says about itself**, for a definition query too:

- `descriptor()` returns the merged descriptor: every dependency is optional, and it has extra fields such as `queryConfig`.
- `kind_capabilities()` returns the wrapper's hand-written lists, not the plugin's.
- `supports_state_reconstruction()` asks the wrapper first (`component_factory.rs:134-139`).
- `query_authoring()` is `Some`, so `has_query_authoring` is true (`lib/src/graph/engine/registry.rs:166`).

After the deletion the plugin's own metadata is what everyone reads. **Compare the two before you delete**: descriptor, four capability lists, state reconstruction. Published schemas, `lib/docs/runtime-architecture.json`, `docs/reference/capabilities.md` and any snapshot of the lists can change. By reading, the plugin's own metadata also supports state reconstruction.

### `with_plugins`

`PluginSet::query_factory` is derived beside the component factories and used only with them (`lib/src/builder.rs:937`). Only `runtime.query_factory` holds the result, and only `pipeline()` and the form read that. A definition query needs none of it.

`select_query_factory` is the only place that refuses a second Continuous Query plugin ("multiple query factories are loaded"). When it goes, put that refusal at registration (plan step 1.5). Today it fires only when somebody asks for the query factory.

**A trap for the closing grep**: the query plugin has its **own** type named `ContinuousQueryFactory` (`components/continuous-models/query/src/lib.rs:98`). It stays.

**What stays from `query.rs`**: `QueryStateStoreResource` (the resource type of every state store), `state_store_claims`, `progress_key`, `progress_identity`. Move them out first.

**Risk**: medium, because of the metadata.

## e. `queries::Query`

**Defined**: `lib/src/queries/traits.rs` (54 lines). One implementation: `GraphQuery` in `lib/src/graph/runtime/graph_query.rs` (122 lines).

**Users**: `lib/src/graph/runtime.rs:29`, `runtime/graph_query.rs:12`; src-test `test_fixtures/instance.rs:42,47`. Nobody outside `lib/src`.

**From a definition query?** Yes, once: `DrasiLib::component_metrics` -> `lib_core/inspection.rs:144-170` -> `runtime.query_instance(id)` -> `output_metrics()`. Replace it with `publication.query_api(id)` -> `QueryApi::output_metrics()` (`lib/src/graph/query/api.rs:81`), which `GraphQuery` calls anyway.

**What else `queries` exports**: `LabelExtractor` and `QueryLabels` (`label_extractor.rs`, 217 lines). They stay: the schema of the graph uses them (`lib/src/graph/runtime.rs:1002,1039`, `graph/query/configuration.rs:65,68`). `queries/tests*` (2,261 lines) runs on the test query and belongs to the third survey.

**Risk**: low.

## f. Separate start and stop

| Function | Defined | Called from |
| --- | --- | --- |
| `Runtime::start_queries` | `lib/src/graph/runtime.rs:643` | `instance/ops.rs:244` |
| `start_query` | `runtime/graph_query/lifecycle.rs:52` | `runtime.rs:569,651`, `query_assembly/handles.rs:75` |
| `stop_query` | `lifecycle.rs:134` | `runtime.rs:624,842`, `graph_query.rs:94` |
| `query_members` | `lifecycle.rs:8` | `event_loop.rs:810`, `runtime.rs:694`, `runtime/configuration.rs:94,344`, `lifecycle.rs:47,118,149`, `graph_query/update.rs:91,331`, `query_assembly/{handles.rs:15,65,91,update.rs:20}`; test `runtime/tests/lifecycle.rs:1047` |
| `query_needs_stop` | `lifecycle.rs:43` | `runtime.rs:841`, `graph_query.rs:90` |

**Does a definition query reach them?**

- `start_queries`: **no.** It goes through `query_declarations_at`, which needs a `declaration` dependency. A definition query starts with all other components in `start_graph_components`.
- `start_query` and `stop_query`: **yes.** `DrasiLib::start_component` -> `Runtime::start_component` (`runtime.rs:560-569`) tests `is_query_at`, which reads the flag of the descriptor, not the form. `stop_component` does the same (`:623`).
- `query_members`: **yes**, and it is just the query itself, because it has no helper. It is a set of one.
- `event_loop.rs:807-810` (`Command::PrepareStateRebuild`, sent from `management/runtime/update_planning.rs:435`): **yes, and for every component that is rebuilt**, also one that is not a query. Replace the call with the set of that one component.
- `removal` in `runtime/configuration.rs:94`: yes; its other branch already gives the set of one.

**What changes for a definition query when these go.** It then takes the path of every other component (`runtime.rs:571-611`):

1. A start after a failed creation retries the creation. Today the start of a query does not.
2. A start of a failed query calls `stop` first. Today it does not.
3. The refusal text changes ("Query '..' cannot start while it is .." becomes "Component '..' ..").
4. A start that waits: today a definition query gets `accept_waiting_start`. The other path returns what `handle.start()` returns. **Check that a waiting query start still gives the same answer.**

Items 1 and 2 are what the accepted lifecycle says for every component, so the change goes toward the model.

`Starting.rebuild_query` (`engine/controller/states.rs:150`, `start.rs:96,175,186`) is a general mark for a rebuild. It only has a query name. Keep it and rename it.

**Risk**: medium: a behaviour change in the public API. Give it its own step and tests.

## g. Input order of a definition query

- **Default: arrival order.** The compiler sets `InputMergePolicy::Arrival` and makes an ordinary pipe for each input. The node takes the first receiver that is ready (`lib/src/graph/engine/processing.rs`).
- **`inputMerge: eventTime`** in the entry (`components/contracts/src/definition.rs:276,460`) becomes `EventTimeAcrossStreams` (`lib/src/definition/compile.rs:2038-2042`). `event_time_selection` (`processing.rs:335-359`) then takes the earliest timestamp among the inputs that are ready **now**. It does not wait for an input that is idle.
- **`source-time-merge`** is a separate continuous model (`lib/src/graph/continuous_models/time_merge/factory.rs:7`). The author adds it as an entry.
- **Ranked queue**: never.

So a query that moves from the form to a definition loses the order by timestamp unless its entry says `inputMerge: eventTime`. Even then it is weaker than the ranked queue: there is no tie-break by source rank and no single shared heap. A test that depends on that order is a test of the ranked queue, and plan step 1.2 already says what to do with those.

## h. `ContinuousModelTestControl`

**Defined** in `lib/src/test_support.rs`. Attached with `DrasiLibBuilder::with_continuous_model_test_control_by_name` (`lib/src/builder.rs`, about `:892`).

**Counts**: src 13 (6), src-test 9 (3), lib/tests 19 (1), components-test 14 (3), lib-integration-tests 2. About 32 tests: `lib/tests/queries/query_test_control.rs` 13, `scheduling/controlled.rs` 7, `continuous_scheduler.rs` 6, `query_plugin/durable/plain.rs` 4, `future_notification_dedup.rs` 2.

- **From the form**: `runtime.test_controls` (`runtime.rs:187`) -> `query_assembly/batch.rs:78,105` -> `PipelineBuilder::with_test_control` -> `QuerySchedulingResource` -> proxy (`proxy/lifecycle.rs:19-41,459-463`) -> `ProgressClock::Query`.
- **From a definition entry**: `Graph::set_test_controls` (`engine.rs:217`, `runtime.rs:334`) -> at each start `launch.rs:245-252` -> `Component::bind_test_support` -> `ProgressClock::Test` and `ControlWakeup` (`test_clock.rs:135`).

The second path works for a definition query and for every other continuous model. `query_test_control.rs` already uses it. **Keep the type, delete the first path.**

One difference: `proxy/binding.rs:450-505` reports the generation of the query for a wrapper-built query and the producer incarnation for a definition query. A test that compares that number will see it.

## i. Queries built by hand in tests

There are two very different groups.

### Group 1: through the wrapper (they must change)

A specification that binds the slot **`indexes`**. Helpers: `lib/tests/support/query/mod.rs` (`query_specification`, `query_specification_with_recovery`, `add_query`) and `lib/tests/support/query/plugin_query.rs` (`Bindings`, `add`, `specification`).

| Helper | Tests that reach it (estimate) |
| --- | --- |
| `plugin_query::add` | 69 in 12 files of `lib/tests`: `queries.rs` 21, `middleware_recovery.rs` 18, `query_faults.rs` 8, `source_transactions.rs` 7, `query_configuration.rs` 3, `query_recovery.rs` 3, and six more with 1 or 2 |
| `query_specification`, `plugin_query::specification` | 29: `graph_bootstrap.rs` 15, host-sdk `factory/query.rs` 5, `query_metrics_observability.rs` 3, others |
| `add_query` | 38 by name, but 27 of them are the separate helper in `lib/src/queries/tests*` (third survey) |
| any use of the slot `"indexes"` | About 160 in `components/host-sdk` and 30 in `lib-integration-tests`, without the tests of other kinds that also have the slot (middleware, transaction, admission) |
| **All together** | **About 290 tests use the wrapper**: 160 + 30, and about 100 in `lib/tests` (the rows above, and tests that bind `indexes` themselves) |

Not tests, but the same way: `examples/lib/observability/src/main.rs`, `examples/lib/with-rocksdb-index/main.rs`, `examples/runtime/stockroom.rs`, `examples/runtime/stockroom_plugins_persistent.rs`, `lib/benches/core_workload.rs`, `lib-integration-tests/src/lib.rs`, and the stockroom crate of the developer guide (`lib/docs/developer-guide/stockroom/`, its own `Cargo.toml`, not a workspace member; it uses `with_query_factory` and `register_query_factory`).

### Group 2: through the plugin's own path (the deletion does not touch them)

- `PluginComponentFactory::create_component_with_processing` and `.._with_processing_resource` (`components/host-sdk/src/plugins/factory/creation.rs:130,149`): 79 calls in 38 files of components tests, 6 in 5 files of `lib-integration-tests`. About 281 tests reach them. They call `construct` directly, with no graph and no wrapper. Most build the query. These do not: `plugin_view.rs`, `continuous_scheduler.rs`, `scheduling/main.rs`, `query_plugin/bootstrap/provider/middleware.rs`, `plugins/tests/processing.rs`.
- A specification that binds **`processing`** with a `PluginProcessingResource`: about 63 tests. Example: `components/host-sdk/tests/query_plugin/upstream_snapshot.rs:100-140`. This is exactly the form that the definition compiler makes.

### The cheap way out for group 1

A test that needs a bare graph can change `indexes` to `processing`, write the plugin's own settings, and take the bootstrap from a provider component, as `upstream_snapshot.rs` does. That is a smaller edit than a full definition, and it uses the same path as a definition query. **Whether such a test counts as "one way to declare a query" is a choice for the primary.** `AGENTS.md` allows a test to build a graph directly.

What these tests bind that a definition entry does not take as an object:

| Need | On the plugin's own path |
| --- | --- |
| A chosen store, with faults | `processing` with `PluginProcessingResource::new(store)`; in a definition, an application state store |
| A bootstrap provider object | A `BootstrapProviderComponent`; in a definition, an application bootstrap provider |
| An owner of source progress | The slot `input_progress`; in a definition the Host makes it |
| A middleware registry | None as a resource. Build the plugin with that registry |
| A physical clock | `PluginProcessingResource::with_scheduling_clock` or `ContinuousModelTestControl` |

## j. `ResultsView` and output metrics

**`ResultsView`**: `lib/src/application/results.rs:96` (public, product) and `components/testing/src/control.rs:461` (test component). Neither belongs to the form or to a removed path. Both read a query's output as a reaction. The two names are only confusing: `lib-integration-tests` uses both (`src/lib.rs:9,65` and `:289`).

**Output metrics**: `DrasiLib::component_metrics` (`lib/src/lib_core/api.rs:799`) -> `lib/src/lib_core/inspection.rs:144-170`. It refuses in two cases with "continuous model '..' reports no output metrics": the component is not a Continuous Query (`runtime.is_query`), or its reader gives no metrics (`api.rs:81`). Both a definition query and a form query pass. This is a limit by role, not a leftover of the form. `progress_metrics` covers every component with a `query_api`.

`QueryApi` is on the definition path and stays. Its field `config: AssignedQueryConfig` ties it to a type of the form; the form's survey must say what replaces it.

## Capability gaps

What a removed path can do and a definition entry cannot do today.

| Gap | Does a caller that stays need it? |
| --- | --- |
| Order by timestamp over all inputs, tie-break by source rank (b) | No product caller. A few tests. `inputMerge: eventTime` is near but weaker. The join of the accepted flow models replaces both |
| A middleware registry given as an object (a, i) | Only tests of middleware faults (`middleware_recovery.rs`, `query_configuration.rs`). A test can build the plugin with its registry |
| A bare graph with a query and no DrasiLib (i) | Tests, `lib/benches/core_workload.rs`, two examples. The `processing` slot gives it |
| `QueryPublicationMode` chosen by the caller (a) | Tests of a store that is not atomic. The own path has `PluginProcessingResource::with_publication` |
| IDs from `create_components` (`build_owned`) (a) | Only `configuration_batch_identity.rs` |
| Asking the plugin registry for "the query factory" (d) | About 150 tests. Needs an accessor by kind |

I found **no gap that a product caller needs**.

## Order of deletion

The plan (steps 1.4 to 1.6) deletes the helper source, then the wrapper, then the test query. **That order does not compile.** The test query (`lib/src/graph/query/fixture*.rs`, 3,342 lines) uses `ContinuousQueryFactory`, `QueryConstruction` and `QuerySchedulingResource`. Do 1.6 before 1.5, and before the helper source of 1.4.

"Fits" = one engineer, about 90 minutes. Lines are rough.

| Step | What | Needs first | Fits? | Shown done by |
| --- | --- | --- | --- | --- |
| P1 | Compare the wrapper's metadata with the plugin's own (descriptor, four lists, reconstruction). Write down each difference | - | Yes | A short list for the primary |
| P2 | Add a Host SDK accessor "component factory by kind". Refuse a second Continuous Query plugin at registration, with a test | - | Yes | The test passes |
| P3 | Move the users of `query_factory()` that only want the component factory (about 75 + 25 + 11 + 9 calls) | P2 | No: 2 or 3 steps, by test program | `git grep 'query_factory()'` shows only callers of the form |
| P4 | Route `start_component`, `stop_component`, `removal` and `PrepareStateRebuild` to the ordinary path (`runtime.rs:560-569,623`; `configuration.rs:94`; `event_loop.rs:807`). For a form query keep the old branch, chosen by its `declaration`. Rename `rebuild_query`. Read output metrics through `QueryApi` | - | Yes | New tests: a definition query that failed creation starts after a retry; a failed one starts again; a waiting start answers as before |
| M1 | Move the 20 callers of `.pipeline(` (31 tests, 12 files) | - | No: 2 steps (`lib/tests` + `lib/src`; host-sdk + `lib-integration-tests`) | `git grep '\.pipeline()' -- '*.rs'` prints nothing |
| M2 | Move `lib/tests` off the slot `indexes` (about 100 tests; change `plugin_query.rs` first, many tests then move unchanged) | choice on `processing` | No: 3 steps | no query specification with `indexes` in `lib/tests` |
| M3 | Move `components/host-sdk` tests (about 160), then `lib-integration-tests` (30), examples and the bench | P3 | No: 5 to 6 steps, by test program | the same grep there |
| D1 | Delete the form (other survey) with `start_queries`, `runtime/graph_query*` (920 lines), `runtime/query_assembly*` (888 lines), `query_members`, `query_needs_stop`, the trait `Query` | P4, all callers of the form moved | No: 2 steps | `git grep -nE 'start_queries\|query_members\|query_needs_stop\|query_declarations_at' -- lib` prints nothing |
| D2 | Delete `DrasiLib::pipeline` and `pipeline.rs` (820); edit `xtask/.../report.rs:2651` | M1, D1 | Yes | `git grep -n PipelineBuilder -- '*.rs'` prints nothing |
| D3 | Delete `ranked.rs`, its tests, `ordered_heap.rs` (1,284), all `Ranked` arms, `RankedEventOrder`, `priorityQueueCapacity` | D2 | Yes | `git grep -nE 'RankedInput\|DesiredPipe::Ranked\|RankedEventOrder\|OrderedHeap\|priority_queue_capacity' -- '*.rs'` prints nothing |
| D4 | Delete the test query (third survey) | its tests moved | see that survey | its own grep |
| D5 | Move out `QueryStateStoreResource`, `state_store_claims`, `progress_key`, `progress_identity`. Then delete the wrapper: the rest of `query.rs`, `construction.rs`, Host `factory/query.rs`, the `query_construction` branches of the proxy (`binding.rs:420-505`, `lifecycle.rs:26,459,561`, `roles.rs:162`, `updates.rs:77,143,412`), `query_authoring` everywhere, `with_query_factory`, `register_query_factory`, `PluginSet::query_factory` | P1, P2, M2, M3, D1, D4 | No: 2 steps (Host SDK, then lib) | `git grep -nE 'QueryAuthoring\|QueryConstruct\|query_authoring\|with_query_factory\|register_query_factory\|query_construction' -- '*.rs'` prints only the stockroom crate |
| D6 | Delete the helper source: `scheduling.rs` (729 with tests), `ProgressClock::Query`, `ResourceEntry::Scheduling`, the compiler's branch, `own_helpers`, the filters in `inspection.rs`, `findings.rs`, `pruning.rs`, the kind in the registry | D2, D4, D5 | Yes | `git grep -nE 'QUERY_SCHEDULED\|QueryScheduled\|QueryScheduling\|query-scheduled' -- '*.rs'` prints nothing |

P1, P2, P4 and M1 can start now, side by side. In every step the workspace builds and the tests of the touched programs pass.

- `queryConfig` / `QUERY_DECLARATION_FIELD` (src 13 in 10 files, components 2): its only readers are the form and the wrapper. After D5 nothing reads it. Plan step 1.8 says what it waits for.
- Use `git grep`. `examples/lib/gpu-cluster-lab/embedded/.build/` holds a git-ignored copy of `drasi-core`, and a plain `grep` finds every name there.
- Definition corpus: `components/host-sdk/tests/definition_corpus/documents/refusals/kind-internal.yaml:5` uses the kind `drasi.source/query-scheduled` to test the refusal of an internal kind. After D6 it is an unknown kind.
- Documents that name these things and that the overhaul leaves alone: `docs/reference/*`, `lib/docs/*`, several `README.md`. `lib/AGENTS.md`, `examples/AGENTS.md:10` and the two plan executors in `.github/agents/` also name them; the `AGENTS.md` files must stay true in the same change.

## Not confirmed

1. Nothing was compiled or run. Each "nothing else uses it" is a statement about names in text.
2. The exact differences between the wrapper's metadata and the plugin's own (step P1). I read the code that makes them, not the two results.
3. Whether a waiting start of a definition query gives the same answer on the ordinary path (item f, 4).
4. The numbers of tests are from a script that follows names. A helper with a common name, or one reached through a macro, can be missed or counted twice.
5. For each file of group 1 in `components/host-sdk`, I did not read whether its query uses a slot that has no equal on the plugin's own path.
6. That no plugin requires `RankedEventOrder`: I found none by name.
