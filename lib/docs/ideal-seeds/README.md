# DrasiLib seeds for every sample app

## Summary

- **117 seed files**, one per DrasiLib instance, cover 90 example programs and
  configs: the sample apps in drasi-core and drasi-server and the
  learning-drasi-server tutorials. Folders mirror each repository's paths.
- **The format** is [FORMAT.md](FORMAT.md): one human-writable file per
  instance, which Drasi Server also uses for each instance it hosts. Component
  fields are the graph's settings; each plugin's own settings are in `config`,
  under the names the plugin's configuration schema declares, and are checked
  against that schema. [PLAN.md](PLAN.md) is the plan to implement it.
- **Every seed passes the format's checks:**
  - the JSON Schema [seed.schema.json](seed.schema.json): only allowed
    sections and fields, value types and allowed values;
  - every kind is a drasi-core plugin in the section for its role, `application`,
    or listed in the seed's header ([tools/plugins.yaml](tools/plugins.yaml) is
    the catalogue); settings DrasiLib fills from the graph are not written;
  - every component, store, provider, middleware name and parameter a seed
    names exists, and there are no cycles;
  - environment, secret and parameter references are well formed.

  With a catalogue of the plugins' published configuration schemas,
  `tools/validate.py --plugins <catalogue.json>` also checks each `config`.
  The format isn't implemented, so no seed has been run.
- **Plugin settings.** Seeds written from Rust programs use the plugins'
  current setting names. Converted seeds copy each Drasi Server or tutorial
  config as it is written, and those configs predate the current plugins (see
  Limits).

## Reading a seed

Each file starts with comment lines, then the YAML:

| Line | Meaning |
|---|---|
| `# Seed for <path> (instance <id>, …)` | The example and the instance, graph or mode it captures |
| `# Not in the seed (Drasi Server settings): …` | Server or host settings that are not DrasiLib's |
| `# No plugin yet: …` | Kinds drasi-core has no plugin for, named by the convention below |
| `# Renamed kinds: …` | Converted seeds: kinds the example names by an older name |
| `# App plugin: …` | Plugins the example builds itself |
| `# Runtime-only (not in the seed): …` | What the app does after startup: pushing data, reading results, UIs, runtime changes |
| `# Note: …` | Mapping decisions, assumptions, and places where an example is stale or inconsistent |

Kinds with no plugin are named `drasi.<technology>/changes` or `/snapshot`,
plus `drasi.standard/script-file-bootstrap` and `drasi.network/dashboard`.
Components a program constructs itself are `kind: application`.

## How the seeds are made

- **Converted seeds.** `tools/convert.py` converts the Drasi Server and
  tutorial YAML configs: the simple `sources/queries/reactions` form, DrasiLib's
  stored topology (`computation.definition`) and solution templates. Settings
  are mapped as follows:

  | Drasi Server setting | Seed equivalent |
  |---|---|
  | `inputs` / `queries` | subscriber-declared `inputs` |
  | A source's `bootstrapProvider` | a `bootstrapProviders` entry plus the source's `bootstrap` |
  | A query | `drasi.query/indexed`; its query settings in `config` |
  | `persistIndex` | a `drasi.rocksdb/indexes` store used by the continuous models |
  | `stateStore`, queue capacities, `dispatchMode`, `bootstrapTimeoutSecs` | dropped, with a Note: drasi-core has no equivalent |
  | `*TimeoutSecs` | `instance.*TimeoutMs` |
  | Older kind names | current kinds ([tools/plugins.yaml](tools/plugins.yaml) `replaces`) |
  | `${VAR:-default}` | `${env:VAR:-default}` |
  | Solution variables | `parameters` |
  | Generated plumbing (results outlets, progress and catalog resources) | dropped |

- **Written seeds.** These are maintained by hand, and `tools/run.sh` never
  overwrites them. They cover:
  - the Rust sample apps, written from each app's code with query text,
    templates and settings copied verbatim;
  - the components that trading and playground create through the REST API
    at startup;
  - move-a-wall, written from its readable graph.
- **Commands.** They work from any directory and need Python 3 with PyYAML
  and jsonschema. `run.sh` reads the `drasi-server` and `learning-drasi-server`
  checkouts next to this folder.
  - `tools/run.sh` regenerates the converted seeds, then checks every seed
    with `tools/validate.py`.
  - `tools/plugin_schema.py <catalogue.json>` combines `seed.schema.json` with
    the plugins' configuration schemas into one schema for editors.
  - `tools/readme.sh` rebuilds this README. It combines `tools/README.head.md`
    with the feature table (`tools/coverage.py`) and the index (`tools/index.py`).

## Format features and the examples that need them

| Feature | Needed by |
|---|---|
| Input options: `port`, `nodes`, `relations`, `pipeline`, per-input `bootstrap` | Tutorials (label filters, unwind/promote pipelines), move-a-wall, gpu-cluster-lab |
| Inputs per named input port; `select`/`except` selectors; `inputs: '*'` | gpu-cluster-lab diagnostics and query log |
| `bootstrap` on sources (a source's provider) and providers per input | Every Drasi Server config with a bootstrap provider, gpu-cluster-lab |
| Empty baseline from stateless inputs; `bootstrap: none` | Mock, counter and HTTP sources; queries that disable bootstrap |
| Named stores (storage provider plugins) and per-role `defaults.storage`; `temporary` stores | Persistent configs, with-rocksdb-index, core_workload, stockroom |
| Pipe settings: `pipeCapacity`, `bootstrapPipeCapacity`, per-input `pipe` including durable QoS queues | Native graphs, trading, stockroom persistence |
| `kind: application` and `services` | Programs that pass in their own sources, reactions and workers; resource soak |
| Pinned `id` with `allowExternalComponentIds` | HTTP sources whose clients post to `/sources/<UUID>/events`, tutorials (dashboards and scripts use UUIDs), gpu-cluster-lab, move-a-wall's browser check |
| Component names in plugin settings (`outputs` aliases) | Log, SSE and HTTP reactions in the drasi-core examples and Stockroom |
| `parameters` and `${param:…}` | Solutions, program generators |
| References: optional, nested defaults, `-json`, presence test, `${seed:dir}`, typed conversion, secret references | Rust apps' environment handling, mssql/mysql generators, gpu-cluster-lab, crate-relative data files |
| `controlInputs`, `delivery`, `completion` (application reactions), query `config.sourceTransactions` | gpu-cluster-lab, stored-procedure reactions, stockroom, SQLite and MySQL transactions |
| `enabled` (conditional components) | gpu-cluster-lab's optional diagnostics |
| `instance.telemetry` (DrasiLib's own settings) | Observability examples |
| `defaults.snapshots` (readers and allow-list) | move-a-wall, gpu-cluster-lab |
| `streams` (fixed stream names) | perf/server |
| "Derived by DrasiLib" rules: graph settings in `config`, storage plumbing, results APIs | Every query, Stockroom persistence, query-results outlets |

## Examples without a seed

| Example | Reason |
|---|---|
| drasi-core `components/legacy/examples/*` (A2A, dashboard, Loki, Cloudflare Radar, GTFS-RT, HERE Traffic, Hyperliquid, Kubernetes, Neo4j, Open511, Oracle, RIS Live, Sui DeepBook, application identity provider) | Legacy-only families with no plugin, outside the build |
| drasi-core `components/host-sdk/examples/managed_instance.rs` | Its graph comes from an external JSON file; none is in the repo (`yaml_pipeline.rs` loads `source-query-reaction.yaml`, which has a seed) |
| drasi-core `components/plugin-sdk/examples/scoped_metrics.rs` | Demonstrates the metrics API; builds no graph |
| drasi-core Stockroom `keygen`, guide test fixtures and code illustrations | Not graphs or lessons; the guide's lesson graphs all have seeds |
| drasi-server `examples/native-postgres.rs` | Generates the same graphs as the postgres recipe seeds |
| drasi-server gpu-cluster-lab `query-isolation` | Drives Continuous Queries directly; no graph components |
| drasi-server `examples/sse-cli`, `native-sse-client`, `react`; learning `tutorials/sse-cli` | Clients; sse-cli only creates a temporary SSE reaction at runtime |
| drasi-server `examples/mssql`, `gpu-cluster-lab/server` | README or placeholder only (mssql is covered by `mssql/server.yaml`) |
| drasi-server test fixtures (`tests/`, the VS Code extension fixture) | Tests, not sample apps |

The getting-started tutorial appears in three places, and each has its own seeds:
- the stored-topology configs in `drasi-server/examples/getting-started`;
- the recipes in `drasi-server/examples/postgres/recipes`;
- the configs in `learning-drasi-server/tutorials/getting-started`.

## Limits

- **Not run.** The seeds are checked against the format's rules, not executed,
  and their `config` blocks are checked against plugin schemas only by hand
  (written seeds) or not at all (converted seeds).
- **Converted seeds use the examples' setting names.** Drasi Server and the
  tutorials have not moved to the current plugins, so their configs use older
  setting names (for example `adaptive*` keys where the HTTP source now takes
  an `adaptive` object, snake_case keys, `sourceId`). Each converted seed is
  correct once its example is updated; `--plugins` will list the differences.
- **Removed kinds have no exact replacement.** The shared-* source kinds are
  gone because every source now serves any number of subscribers; converted
  seeds use the usual replacement, but some settings need the transaction kind
  instead (`drasi.mysql/transactions`, `drasi.sqlite/replay-transactions`).
- **Stale examples.** Notes in the seeds record where an example no longer
  matches current code. The common cases:
  - HTTP source event URLs are keyed by component UUID, not by name.
  - Reactions refuse unauthenticated `0.0.0.0` listeners.
  - The Stockroom guide crate and some Drasi Server examples still use older
    kind names and APIs and do not build against current drasi-core.
- **Not in the format**, by choice:
  - repeating a component N times (benchmark counts);
  - the apps' lenient parsing of environment values (recorded in Notes);
  - IDs derived from names, suggested so clients could compute a component's UUID. Pinned `id`s cover today's needs.
- **Defined but unused.** Some format features rest on DrasiLib capabilities that
  no example uses yet; they are listed under [Defined but used by no seed](#defined-but-used-by-no-seed).

## Feature use (generated)

| Feature | Seeds | Examples |
|---|---|---|
| several inputs (reactions) | 51 | core three-query, core bench core_workload.application, core bench core_workload.join, … |
| top-level `defaults` | 46 | core components/host-sdk/examples/plugin_fast_path, core observability.follow, core observability.latency, … |
| `kind: application` | 43 | core components/host-sdk/examples/plugin_fast_path, core builder, core constructor, … |
| `${env:…}` reference | 41 | core observability.follow, core observability.latency, core observability.postgres, … |
| `bootstrap: none` | 39 | core components/host-sdk/examples/source-query-reaction, core observability.follow, core observability.latency, … |
| query `config.outboxCapacity` | 39 | core components/host-sdk/examples/source-query-reaction, core constructor, core observability.follow, … |
| component `description` | 38 | core components/host-sdk/examples/plugin_fast_path, core builder, core constructor, … |
| defaults.pipeCapacity | 38 | core components/host-sdk/examples/plugin_fast_path, core observability.follow, core observability.latency, … |
| `bootstrap.provider` on a source | 35 | guide stockroom.state, server config/server-with-env-vars, server dev-tools/react/examples/config/server, … |
| component `completion` | 31 | core components/host-sdk/examples/plugin_fast_path, core observability.follow, core observability.latency, … |
| component `id` | 21 | core builder, core constructor, core three-query, … |
| instance.allowExternalComponentIds | 21 | core builder, core constructor, core three-query, … |
| input option `pipe` | 14 | core components/host-sdk/examples/source-query-reaction, core builder, core constructor, … |
| store kind `drasi.rocksdb/indexes` | 14 | core with-rocksdb-index, core runtime stockroom_plugins_persistent, core bench core_workload.persistent-aggregate, … |
| top-level `storage` | 14 | core with-rocksdb-index, core runtime stockroom_plugins_persistent, core bench core_workload.persistent-aggregate, … |
| query `config.language: gql` | 13 | server getting-started/configs/getting-started-step-3, server getting-started/configs/getting-started-step-4, server getting-started/configs/getting-started-step-5, … |
| pipe kind `bounded` | 12 | core components/host-sdk/examples/source-query-reaction, core builder, core constructor, … |
| query `config.joins` | 11 | core bench core_workload.join, guide stockroom.join, server gpu-cluster-lab/embedded, … |
| query `config.result` | 11 | server gpu-cluster-lab/embedded, server move-a-wall/server, tutorial building-comfort/server-config, … |
| several inputs (continuous models) | 10 | guide stockroom.join, server configs/04-query-patterns/multi-source-queries, server gpu-cluster-lab/embedded, … |
| defaults.bootstrapPipeCapacity | 8 | guide stockroom.state, server mssql/server, server mysql/server.programmatic, … |
| component `storage` | 7 | core with-rocksdb-index, core runtime stockroom_plugins_persistent, core bench core_workload.persistent-aggregate, … |
| `${param:…}` reference | 6 | server computation/server, server perf/server, server sqlite/server-file, … |
| defaults.storage (per role) | 6 | server configs/05-advanced-features/multi-instance.analytics, server configs/05-advanced-features/multi-instance.audit, server configs/05-advanced-features/persistent-storage, … |
| instance.telemetry | 6 | core observability.follow, core observability.latency, core observability.postgres, … |
| top-level `parameters` | 6 | server computation/server, server perf/server, server sqlite/server-file, … |
| `${secret:…}` reference | 5 | core observability.postgres, guide stockroom.state, server gpu-cluster-lab/embedded, … |
| component `version` | 5 | guide stockroom.lifecycle, guide stockroom.managed, guide stockroom.plugins, … |
| defaults.storage | 5 | server move-a-wall/server, server sqlite/server-shared, server sqlite/server-single, … |
| query `config.sourceTransactions` | 5 | guide stockroom.state, server gpu-cluster-lab/embedded, server mysql/server.programmatic, … |
| YAML anchor/alias | 4 | core bench core_resource_soak.replacement, server gpu-cluster-lab/embedded, server mysql/server.programmatic, … |
| `${seed:dir}` reference | 4 | core builder, core constructor, core three-query, … |
| `bootstrap.provider` on a continuous model | 4 | core builder, core constructor, core three-query, … |
| component `delivery` | 4 | core runtime stockroom_plugins_persistent, guide stockroom.state, server mssql/server, … |
| input option `nodes` | 4 | tutorial building-comfort/server-config, tutorial curbside-pickup/server-config, tutorial high-risk-containers/server-config, … |
| `services` section | 3 | core bench core_resource_soak.replacement, core bench core_resource_soak.single, guide stockroom.lifecycle |
| `temporary` store | 3 | core with-rocksdb-index, core bench core_workload.persistent-aggregate, server mysql/server.programmatic |
| component `streams` | 3 | core bench core_workload.persistent-aggregate, core bench core_workload.plugins, server perf/server |
| defaults.autoStart | 3 | core runtime graph.lifecycle, core bench core_resource_soak.replacement, core bench core_resource_soak.single |
| input option `pipeline` | 3 | server gpu-cluster-lab/embedded, tutorial high-risk-containers/server-config, tutorial otel-observability/server-config |
| pipe kind `qos` | 3 | core with-rocksdb-index, core runtime stockroom_plugins_persistent, guide stockroom.state |
| query `config.middleware` | 3 | server gpu-cluster-lab/embedded, tutorial high-risk-containers/server-config, tutorial otel-observability/server-config |
| `${env-json:…}`/`${secret-json:…}` reference | 2 | server mssql/server, server mysql/server.programmatic |
| defaults.snapshots | 2 | server gpu-cluster-lab/embedded, server move-a-wall/server |
| optional `${env:NAME:-}` | 2 | core observability.follow, core observability.postgres |
| top-level `secretStores` | 2 | core observability.postgres, guide stockroom.state |
| `inputs` per input port | 1 | server gpu-cluster-lab/embedded |
| component `controlInputs` | 1 | server gpu-cluster-lab/embedded |
| component `enabled` | 1 | server gpu-cluster-lab/embedded |
| input option `bootstrap` | 1 | server move-a-wall/server |
| input option `except` | 1 | server gpu-cluster-lab/embedded |
| input option `relations` | 1 | tutorial otel-observability/server-config |
| input option `select` | 1 | server gpu-cluster-lab/embedded |
| nested reference in a default | 1 | server trading/trading |
| presence test `${env:NAME:+value}` | 1 | server gpu-cluster-lab/embedded |

## Defined but used by no seed

top-level `identityProviders`, component `identity`, instance timeouts, instance.feedbackShutdown, input option `port`, input `name.port`, pipe kind `broadcast`, store kind `drasi.garnet/indexes`, store kind `application`, reaction `bootstrap: inputs`, `inputs` as '*' or a reference, query `config.publication`

## No plugin yet

| Kind | Seeds |
|---|---|
| `drasi.kubernetes/changes` | 2 |
| `drasi.kubernetes/snapshot` | 2 |
| `drasi.network/dashboard` | 4 |
| `drasi.standard/script-file-bootstrap` | 2 |

## App plugins

- `gpu.lab/configuration` (1)
- `gpu.lab/placement-planner` (1)
- `gpu.lab/plan-writer` (1)
- `gpu.lab/runtime-status` (1)
- `gpu.lab/telemetry-simulator` (1)
- `move-a-wall/scene` (1)
- `stockroom/alerts` (1)
- `stockroom/file` (1)
- `stockroom/lifecycle-probe` (1)


## Index (generated)

### drasi-core

| Seed | Example | Instance / variant |
|---|---|---|
| [`components/host-sdk/examples/plugin_fast_path.yaml`](drasi-core/components/host-sdk/examples/plugin_fast_path.yaml) | `components/host-sdk/examples/plugin_fast_path.rs` | plugin-fast-path (benchmark tool) |
| [`components/host-sdk/examples/source-query-reaction.yaml`](drasi-core/components/host-sdk/examples/source-query-reaction.yaml) | `components/host-sdk/examples/source-query-reaction.yaml` | yaml-pipeline |
| [`examples/lib/builder.yaml`](drasi-core/examples/lib/builder.yaml) | `examples/lib/builder` | http-source-example |
| [`examples/lib/constructor.yaml`](drasi-core/examples/lib/constructor.yaml) | `examples/lib/constructor` | http-source-api-example |
| [`examples/lib/observability.follow.yaml`](drasi-core/examples/lib/observability.follow.yaml) | `examples/lib/observability/src/main.rs` | source-trace-demo, mode follow |
| [`examples/lib/observability.latency.yaml`](drasi-core/examples/lib/observability.latency.yaml) | `examples/lib/observability/src/main.rs` | source-trace-demo, mode latency |
| [`examples/lib/observability.postgres.yaml`](drasi-core/examples/lib/observability.postgres.yaml) | `examples/lib/observability/src/main.rs` | source-trace-demo, mode postgres |
| [`examples/lib/otel-getting-started.yaml`](drasi-core/examples/lib/otel-getting-started.yaml) | `examples/lib/otel-getting-started` | otel-getting-started |
| [`examples/lib/three-query.yaml`](drasi-core/examples/lib/three-query.yaml) | `examples/lib/three-query` | stock-monitor |
| [`examples/lib/with-rocksdb-index.yaml`](drasi-core/examples/lib/with-rocksdb-index.yaml) | `examples/lib/with-rocksdb-index` | rocksdb-example |
| [`examples/query/process_monitor.yaml`](drasi-core/examples/query/process_monitor.yaml) | `examples/query/process_monitor.rs` | process-monitor (equivalent DrasiLib graph) |
| [`examples/query/temperature.yaml`](drasi-core/examples/query/temperature.yaml) | `examples/query/temperature.rs` | temperature (equivalent DrasiLib graph) |
| [`examples/query/vehicles.yaml`](drasi-core/examples/query/vehicles.yaml) | `examples/query/vehicles.rs` | vehicles (equivalent DrasiLib graph) |
| [`examples/runtime/graph.chain.yaml`](drasi-core/examples/runtime/graph.chain.yaml) | `examples/runtime/graph.rs` | chain, graph chain |
| [`examples/runtime/graph.direct.yaml`](drasi-core/examples/runtime/graph.direct.yaml) | `examples/runtime/graph.rs` | direct, graph direct |
| [`examples/runtime/graph.lifecycle.yaml`](drasi-core/examples/runtime/graph.lifecycle.yaml) | `examples/runtime/graph.rs` | lifecycle, graph lifecycle |
| [`examples/runtime/graph_instance.yaml`](drasi-core/examples/runtime/graph_instance.yaml) | `examples/runtime/graph_instance.rs` | parallel-example |
| [`examples/runtime/graph_runtime.yaml`](drasi-core/examples/runtime/graph_runtime.yaml) | `examples/runtime/graph_runtime.rs` | plugin-runtime-example |
| [`examples/runtime/stockroom.basic.yaml`](drasi-core/examples/runtime/stockroom.basic.yaml) | `examples/runtime/stockroom.rs` | stockroom, mode basic |
| [`examples/runtime/stockroom.graph.yaml`](drasi-core/examples/runtime/stockroom.graph.yaml) | `examples/runtime/stockroom.rs` | stockroom, mode graph |
| [`examples/runtime/stockroom_plugins_persistent.yaml`](drasi-core/examples/runtime/stockroom_plugins_persistent.yaml) | `examples/runtime/stockroom_plugins_persistent.rs` | stockroom-plugin-persistent |
| [`lib/benches/core_resource_soak.replacement.yaml`](drasi-core/lib/benches/core_resource_soak.replacement.yaml) | `lib/benches/core_resource_soak.rs` | resource-soak, mode replacement (benchmark tool) |
| [`lib/benches/core_resource_soak.single.yaml`](drasi-core/lib/benches/core_resource_soak.single.yaml) | `lib/benches/core_resource_soak.rs` | resource-soak, mode single (benchmark tool) |
| [`lib/benches/core_workload.application.yaml`](drasi-core/lib/benches/core_workload.application.yaml) | `lib/benches/core_workload.rs` | core-workload, execution application (benchmark tool) |
| [`lib/benches/core_workload.join.yaml`](drasi-core/lib/benches/core_workload.join.yaml) | `lib/benches/core_workload.rs` | core-workload, execution application, workload join (benchmark tool) |
| [`lib/benches/core_workload.persistent-aggregate.yaml`](drasi-core/lib/benches/core_workload.persistent-aggregate.yaml) | `lib/benches/core_workload.rs` | core-workload, execution plugins, workload persistent-aggregate (benchmark tool) |
| [`lib/benches/core_workload.plugins.yaml`](drasi-core/lib/benches/core_workload.plugins.yaml) | `lib/benches/core_workload.rs` | core-workload, execution plugins (benchmark tool) |
| [`lib/benches/fast_path.yaml`](drasi-core/lib/benches/fast_path.yaml) | `lib/benches/fast_path.rs` | fast-path (benchmark tool) |
| [`lib/docs/developer-guide/stockroom.audit.yaml`](drasi-core/lib/docs/developer-guide/stockroom.audit.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode audit |
| [`lib/docs/developer-guide/stockroom.callback.yaml`](drasi-core/lib/docs/developer-guide/stockroom.callback.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode callback |
| [`lib/docs/developer-guide/stockroom.chain.yaml`](drasi-core/lib/docs/developer-guide/stockroom.chain.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode chain |
| [`lib/docs/developer-guide/stockroom.default.yaml`](drasi-core/lib/docs/developer-guide/stockroom.default.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode default |
| [`lib/docs/developer-guide/stockroom.join.yaml`](drasi-core/lib/docs/developer-guide/stockroom.join.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode join |
| [`lib/docs/developer-guide/stockroom.lifecycle.yaml`](drasi-core/lib/docs/developer-guide/stockroom.lifecycle.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom-lifecycle, graph lifecycle |
| [`lib/docs/developer-guide/stockroom.live.yaml`](drasi-core/lib/docs/developer-guide/stockroom.live.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode live |
| [`lib/docs/developer-guide/stockroom.managed.yaml`](drasi-core/lib/docs/developer-guide/stockroom.managed.yaml) | `lib/docs/developer-guide/stockroom/src/managed.rs` | stockroom-managed, mode managed |
| [`lib/docs/developer-guide/stockroom.normalize.yaml`](drasi-core/lib/docs/developer-guide/stockroom.normalize.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode normalize |
| [`lib/docs/developer-guide/stockroom.plugins.yaml`](drasi-core/lib/docs/developer-guide/stockroom.plugins.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode plugins |
| [`lib/docs/developer-guide/stockroom.reorders.yaml`](drasi-core/lib/docs/developer-guide/stockroom.reorders.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode reorders |
| [`lib/docs/developer-guide/stockroom.state.yaml`](drasi-core/lib/docs/developer-guide/stockroom.state.yaml) | `lib/docs/developer-guide/stockroom/src/persistence.rs` | stockroom-persistent, mode state |
| [`lib/docs/developer-guide/stockroom.stream.yaml`](drasi-core/lib/docs/developer-guide/stockroom.stream.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode stream |
| [`lib/docs/developer-guide/stockroom.sustained.yaml`](drasi-core/lib/docs/developer-guide/stockroom.sustained.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode sustained |
| [`lib/docs/developer-guide/stockroom.totals-filtered.yaml`](drasi-core/lib/docs/developer-guide/stockroom.totals-filtered.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode totals-filtered |
| [`lib/docs/developer-guide/stockroom.totals.yaml`](drasi-core/lib/docs/developer-guide/stockroom.totals.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode totals |
| [`lib/docs/developer-guide/stockroom.webhook.yaml`](drasi-core/lib/docs/developer-guide/stockroom.webhook.yaml) | `lib/docs/developer-guide/stockroom/src/main.rs` | stockroom, mode webhook |

### drasi-server

| Seed | Example | Instance / variant |
|---|---|---|
| [`config/server-docker.yaml`](drasi-server/config/server-docker.yaml) | `config/server-docker.yaml` | 1be50fe6-0dbf-4341-8836-73b23dbee2a1 |
| [`config/server-minimal.yaml`](drasi-server/config/server-minimal.yaml) | `config/server-minimal.yaml` | 5fe76da1-bce9-4a6d-896a-23a0f9afb762 |
| [`config/server-with-env-vars.yaml`](drasi-server/config/server-with-env-vars.yaml) | `config/server-with-env-vars.yaml` | ${SERVER_ID:-drasi-server-1} |
| [`dev-tools/react/examples/config/server.yaml`](drasi-server/dev-tools/react/examples/config/server.yaml) | `dev-tools/react/examples/config/server.yaml` | cold-chain |
| [`examples/basic_setup.yaml`](drasi-server/examples/basic_setup.yaml) | `examples/basic_setup.rs` | instance: a new random UUID each run |
| [`examples/configs/01-fundamentals/first-continuous-query.yaml`](drasi-server/examples/configs/01-fundamentals/first-continuous-query.yaml) | `examples/configs/01-fundamentals/first-continuous-query.yaml` | query-demo-server |
| [`examples/configs/01-fundamentals/hello-world.yaml`](drasi-server/examples/configs/01-fundamentals/hello-world.yaml) | `examples/configs/01-fundamentals/hello-world.yaml` | hello-world-server |
| [`examples/configs/01-fundamentals/mock-with-logging.yaml`](drasi-server/examples/configs/01-fundamentals/mock-with-logging.yaml) | `examples/configs/01-fundamentals/mock-with-logging.yaml` | mock-logging-demo |
| [`examples/configs/02-sources/grpc-streaming-source.yaml`](drasi-server/examples/configs/02-sources/grpc-streaming-source.yaml) | `examples/configs/02-sources/grpc-streaming-source.yaml` | grpc-source-demo |
| [`examples/configs/02-sources/http-webhook-receiver.yaml`](drasi-server/examples/configs/02-sources/http-webhook-receiver.yaml) | `examples/configs/02-sources/http-webhook-receiver.yaml` | http-source-demo |
| [`examples/configs/02-sources/postgres-cdc-complete.yaml`](drasi-server/examples/configs/02-sources/postgres-cdc-complete.yaml) | `examples/configs/02-sources/postgres-cdc-complete.yaml` | postgres-cdc-demo |
| [`examples/configs/03-reactions/grpc-streaming-reaction.yaml`](drasi-server/examples/configs/03-reactions/grpc-streaming-reaction.yaml) | `examples/configs/03-reactions/grpc-streaming-reaction.yaml` | grpc-reaction-demo |
| [`examples/configs/03-reactions/http-webhook-sender.yaml`](drasi-server/examples/configs/03-reactions/http-webhook-sender.yaml) | `examples/configs/03-reactions/http-webhook-sender.yaml` | http-webhook-demo |
| [`examples/configs/03-reactions/log-with-templates.yaml`](drasi-server/examples/configs/03-reactions/log-with-templates.yaml) | `examples/configs/03-reactions/log-with-templates.yaml` | log-templates-demo |
| [`examples/configs/03-reactions/profiler-performance.yaml`](drasi-server/examples/configs/03-reactions/profiler-performance.yaml) | `examples/configs/03-reactions/profiler-performance.yaml` | profiler-demo |
| [`examples/configs/03-reactions/sse-browser-streaming.yaml`](drasi-server/examples/configs/03-reactions/sse-browser-streaming.yaml) | `examples/configs/03-reactions/sse-browser-streaming.yaml` | sse-streaming-demo |
| [`examples/configs/04-query-patterns/aggregation-queries.yaml`](drasi-server/examples/configs/04-query-patterns/aggregation-queries.yaml) | `examples/configs/04-query-patterns/aggregation-queries.yaml` | aggregation-demo |
| [`examples/configs/04-query-patterns/filter-and-projection.yaml`](drasi-server/examples/configs/04-query-patterns/filter-and-projection.yaml) | `examples/configs/04-query-patterns/filter-and-projection.yaml` | filter-projection-demo |
| [`examples/configs/04-query-patterns/multi-source-queries.yaml`](drasi-server/examples/configs/04-query-patterns/multi-source-queries.yaml) | `examples/configs/04-query-patterns/multi-source-queries.yaml` | multi-source-demo |
| [`examples/configs/04-query-patterns/time-based-triggers.yaml`](drasi-server/examples/configs/04-query-patterns/time-based-triggers.yaml) | `examples/configs/04-query-patterns/time-based-triggers.yaml` | time-triggers-demo |
| [`examples/configs/05-advanced-features/adaptive-batching.yaml`](drasi-server/examples/configs/05-advanced-features/adaptive-batching.yaml) | `examples/configs/05-advanced-features/adaptive-batching.yaml` | adaptive-batching-demo |
| [`examples/configs/05-advanced-features/capacity-tuning.yaml`](drasi-server/examples/configs/05-advanced-features/capacity-tuning.yaml) | `examples/configs/05-advanced-features/capacity-tuning.yaml` | capacity-tuning-demo |
| [`examples/configs/05-advanced-features/multi-instance.analytics.yaml`](drasi-server/examples/configs/05-advanced-features/multi-instance.analytics.yaml) | `examples/configs/05-advanced-features/multi-instance.yaml` | analytics |
| [`examples/configs/05-advanced-features/multi-instance.audit.yaml`](drasi-server/examples/configs/05-advanced-features/multi-instance.audit.yaml) | `examples/configs/05-advanced-features/multi-instance.yaml` | audit |
| [`examples/configs/05-advanced-features/multi-instance.monitoring.yaml`](drasi-server/examples/configs/05-advanced-features/multi-instance.monitoring.yaml) | `examples/configs/05-advanced-features/multi-instance.yaml` | monitoring |
| [`examples/configs/05-advanced-features/persistent-storage.yaml`](drasi-server/examples/configs/05-advanced-features/persistent-storage.yaml) | `examples/configs/05-advanced-features/persistent-storage.yaml` | persistent-storage-demo |
| [`examples/configs/05-advanced-features/read-only-deployment.yaml`](drasi-server/examples/configs/05-advanced-features/read-only-deployment.yaml) | `examples/configs/05-advanced-features/read-only-deployment.yaml` | read-only-demo |
| [`examples/configs/06-real-world-scenarios/absence-of-change.yaml`](drasi-server/examples/configs/06-real-world-scenarios/absence-of-change.yaml) | `examples/configs/06-real-world-scenarios/absence-of-change.yaml` | absence-detection-system |
| [`examples/configs/06-real-world-scenarios/iot-sensor-alerts.yaml`](drasi-server/examples/configs/06-real-world-scenarios/iot-sensor-alerts.yaml) | `examples/configs/06-real-world-scenarios/iot-sensor-alerts.yaml` | iot-sensor-system |
| [`examples/configs/06-real-world-scenarios/order-exception-handling.yaml`](drasi-server/examples/configs/06-real-world-scenarios/order-exception-handling.yaml) | `examples/configs/06-real-world-scenarios/order-exception-handling.yaml` | order-exception-system |
| [`examples/configs/06-real-world-scenarios/real-time-dashboard.yaml`](drasi-server/examples/configs/06-real-world-scenarios/real-time-dashboard.yaml) | `examples/configs/06-real-world-scenarios/real-time-dashboard.yaml` | dashboard-backend |
| [`examples/getting-started/configs/getting-started-step-3.yaml`](drasi-server/examples/getting-started/configs/getting-started-step-3.yaml) | `examples/getting-started/configs/getting-started-step-3.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/getting-started/configs/getting-started-step-4.yaml`](drasi-server/examples/getting-started/configs/getting-started-step-4.yaml) | `examples/getting-started/configs/getting-started-step-4.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/getting-started/configs/getting-started-step-5.yaml`](drasi-server/examples/getting-started/configs/getting-started-step-5.yaml) | `examples/getting-started/configs/getting-started-step-5.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/getting-started/configs/getting-started-step-6.yaml`](drasi-server/examples/getting-started/configs/getting-started-step-6.yaml) | `examples/getting-started/configs/getting-started-step-6.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/getting-started/server-config.yaml`](drasi-server/examples/getting-started/server-config.yaml) | `examples/getting-started/server-config.yaml` | getting-started-server |
| [`examples/github-webhooks/server-config.yaml`](drasi-server/examples/github-webhooks/server-config.yaml) | `examples/github-webhooks/server-config.yaml` | github-webhooks-server |
| [`examples/gpu-cluster-lab/embedded.yaml`](drasi-server/examples/gpu-cluster-lab/embedded.yaml) | `examples/gpu-cluster-lab/embedded/src/main.rs` | gpu-demo |
| [`examples/move-a-wall/server.yaml`](drasi-server/examples/move-a-wall/server.yaml) | `examples/move-a-wall/server.yaml` | move-a-wall |
| [`examples/mysql/server.yaml`](drasi-server/examples/mysql/server.yaml) | `examples/mysql/server.yaml` | mysql |
| [`examples/computation/server.yaml`](drasi-server/examples/computation/server.yaml) | `examples/computation/server.yaml` | server-example |
| [`examples/mssql/server.yaml`](drasi-server/examples/mssql/server.yaml) | `examples/mssql/server.yaml` | server-mssql |
| [`examples/mysql/server.programmatic.yaml`](drasi-server/examples/mysql/server.programmatic.yaml) | `examples/mysql/server.yaml` | mysql (programmatic variant) |
| [`examples/perf/server.yaml`](drasi-server/examples/perf/server.yaml) | `examples/perf/server.yaml` | performance, mode http, default --queries rooms |
| [`examples/sqlite/server-file.yaml`](drasi-server/examples/sqlite/server-file.yaml) | `examples/sqlite/server-file.yaml` | server-sqlite |
| [`examples/sqlite/server-shared.yaml`](drasi-server/examples/sqlite/server-shared.yaml) | `examples/sqlite/server-shared.yaml` | server-sqlite |
| [`examples/sqlite/server-single.yaml`](drasi-server/examples/sqlite/server-single.yaml) | `examples/sqlite/server-single.yaml` | server-sqlite |
| [`examples/observability/drasi-server.yaml`](drasi-server/examples/observability/drasi-server.yaml) | `examples/observability/drasi-server.yaml` | ${DRASI_DEMO_INSTANCE} |
| [`examples/observability/postgres-config.yaml`](drasi-server/examples/observability/postgres-config.yaml) | `examples/observability/postgres-config.yaml` | ${DRASI_DEMO_INSTANCE} |
| [`examples/observability/server-config.yaml`](drasi-server/examples/observability/server-config.yaml) | `examples/observability/server-config.yaml` | no instances |
| [`examples/playground/app/examples/playground/server/playground.yaml`](drasi-server/examples/playground/app/examples/playground/server/playground.yaml) | `examples/playground/app/examples/playground/server/playground.yaml` | c99a43b2-cb1e-478b-b3d6-f710cf09f084 |
| [`examples/playground/server/playground.yaml`](drasi-server/examples/playground/server/playground.yaml) | `examples/playground/server/playground.yaml` | playground-server |
| [`examples/postgres/recipes/getting-started-server.yaml`](drasi-server/examples/postgres/recipes/getting-started-server.yaml) | `examples/postgres/recipes/getting-started-server.yaml` | getting-started-server |
| [`examples/postgres/recipes/getting-started-step-3.yaml`](drasi-server/examples/postgres/recipes/getting-started-step-3.yaml) | `examples/postgres/recipes/getting-started-step-3.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/postgres/recipes/getting-started-step-4.yaml`](drasi-server/examples/postgres/recipes/getting-started-step-4.yaml) | `examples/postgres/recipes/getting-started-step-4.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/postgres/recipes/getting-started-step-5.yaml`](drasi-server/examples/postgres/recipes/getting-started-step-5.yaml) | `examples/postgres/recipes/getting-started-step-5.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/postgres/recipes/getting-started-step-6.yaml`](drasi-server/examples/postgres/recipes/getting-started-step-6.yaml) | `examples/postgres/recipes/getting-started-step-6.yaml` | ccc77569-0c72-4865-ac2b-3cde1ef03d8d |
| [`examples/postgres/recipes/order-exception-handling.yaml`](drasi-server/examples/postgres/recipes/order-exception-handling.yaml) | `examples/postgres/recipes/order-exception-handling.yaml` | order-exception-system |
| [`examples/postgres/recipes/postgres-cdc-complete.yaml`](drasi-server/examples/postgres/recipes/postgres-cdc-complete.yaml) | `examples/postgres/recipes/postgres-cdc-complete.yaml` | postgres-cdc-demo |
| [`examples/trading/trading.yaml`](drasi-server/examples/trading/trading.yaml) | `examples/trading` | trading-server |
| [`solutions/iot-temperature-monitor.yaml`](drasi-server/solutions/iot-temperature-monitor.yaml) | `solutions/iot-temperature-monitor.yaml` | iot-monitor, solution |
| [`solutions/simple-log-pipeline.yaml`](drasi-server/solutions/simple-log-pipeline.yaml) | `solutions/simple-log-pipeline.yaml` | simple-pipeline, solution |

### learning-drasi-server

| Seed | Example | Instance / variant |
|---|---|---|
| [`tutorials/building-comfort/server-config.yaml`](learning-drasi-server/tutorials/building-comfort/server-config.yaml) | `tutorials/building-comfort/server-config.yaml` | building-comfort-server |
| [`tutorials/curbside-pickup/server-config.yaml`](learning-drasi-server/tutorials/curbside-pickup/server-config.yaml) | `tutorials/curbside-pickup/server-config.yaml` | curbside-pickup-server |
| [`tutorials/getting-started/configs/getting-started-step-3.yaml`](learning-drasi-server/tutorials/getting-started/configs/getting-started-step-3.yaml) | `tutorials/getting-started/configs/getting-started-step-3.yaml` | getting-started-server |
| [`tutorials/getting-started/configs/getting-started-step-4.yaml`](learning-drasi-server/tutorials/getting-started/configs/getting-started-step-4.yaml) | `tutorials/getting-started/configs/getting-started-step-4.yaml` | getting-started-server |
| [`tutorials/getting-started/configs/getting-started-step-5.yaml`](learning-drasi-server/tutorials/getting-started/configs/getting-started-step-5.yaml) | `tutorials/getting-started/configs/getting-started-step-5.yaml` | getting-started-server |
| [`tutorials/getting-started/configs/getting-started-step-6.yaml`](learning-drasi-server/tutorials/getting-started/configs/getting-started-step-6.yaml) | `tutorials/getting-started/configs/getting-started-step-6.yaml` | getting-started-server |
| [`tutorials/getting-started/server-config.yaml`](learning-drasi-server/tutorials/getting-started/server-config.yaml) | `tutorials/getting-started/server-config.yaml` | getting-started-server |
| [`tutorials/high-risk-containers/server-config.yaml`](learning-drasi-server/tutorials/high-risk-containers/server-config.yaml) | `tutorials/high-risk-containers/server-config.yaml` | high-risk-containers-server |
| [`tutorials/otel-observability/server-config.yaml`](learning-drasi-server/tutorials/otel-observability/server-config.yaml) | `tutorials/otel-observability/server-config.yaml` | otel-observability-server |
| [`tutorials/trading/trading.yaml`](learning-drasi-server/tutorials/trading/trading.yaml) | `tutorials/trading` | trading-server |

