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
