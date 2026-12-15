# GPU Cluster Lab: shared files

Everything the lab is made of, apart from what runs it: the graph definition,
the simulator plugin, the domain and control service crates, the database
migrations, the policies and the UI. Both versions of the lab use these files
unchanged: the [lab's own host](../embedded/README.md) and the
[Drasi Server version](../../../../../drasi-server/examples/gpu-cluster-lab/server/README.md).

To run the lab, and for how the parts work together, read the
[operating and design guide](../embedded/README.md).

| Path | Contents |
|---|---|
| [gpu-demo.yaml](gpu-demo.yaml) | The graph: the definition of the `gpu-demo` instance, with every component, its settings and its inputs. |
| [crates/contracts](crates/contracts) | Package `gpu-contracts`: the domain types and their validation, the serving profiles, the starting scenarios, policy assessment and plan validation. |
| [crates/simulator](crates/simulator) | Package `gpu-simulator`: the model of the fleet (plan application, policy enforcement, GPU reports), with no Drasi dependency. |
| [crates/plugin](crates/plugin) | Package `gpu-lab`: the lab's one plugin, the continuous model `gpu-lab.continuous-model/telemetry-simulator`, on the Drasi plugin SDK. |
| [crates/control](crates/control) | Package `gpu-control`: the control service's library (database operations, proposal evaluation, readiness). Its executable's source is [../embedded/control/main.rs](../embedded/control/main.rs). |
| [migrations](migrations) | The database schema, triggers and publication (`0001_fleet.sql`) and the role grants (`0002_roles.sql`). |
| [policies](policies) | The two Rego modules the definition embeds: `placement.rego` and `eligibility.rego`. |
| [ui](ui) | The browser UI: React, TypeScript, Vite. |
| [docs](docs) | The original specification and its runbook. The implementation's architecture differs from them. |

## The definition

[gpu-demo.yaml](gpu-demo.yaml) is the whole graph. It names only plugin kinds and
settings, so any host that has the plugins can run it:

| Kind | Plugin crate | Used for |
|---|---|---|
| `drasi.state-store/rocksdb` | `drasi-state-store-rocksdb`, which Drasi Server registers itself | The store `gpu-db-indexes`. |
| `drasi.source/postgres-transactions` | `drasi-source-postgres` | The source `postgres`. |
| `drasi.bootstrap-provider/postgres-coordinated` | `drasi-bootstrap-provider-postgres` | The bootstrap provider `postgres-bootstrap`. |
| `drasi.continuous-model/stateful-middleware` | `drasi-continuous-model-middleware` | The relay `tables`. |
| `drasi.continuous-model/query` | `drasi-continuous-model-query` | 21 Continuous Queries. |
| `drasi.continuous-model/policy` | `drasi-continuous-model-policy` | `policy`. |
| `drasi.continuous-model/optimization` | `drasi-continuous-model-optimizer` | `solver` and `capacity-check`. |
| `gpu-lab.continuous-model/telemetry-simulator` | `gpu-lab` (this directory) | `simulator`. |
| `drasi.reaction/http` | `drasi-reaction-http` | `plan-proposals`. |
| `drasi.reaction/sse` | `drasi-reaction-sse` | `gpu-demo-ui`. |

The definition reads `PGHOST`, `PGPORT`, `REPLICATION_PASSWORD`, `GPU_STATE_DIR`,
`PLAN_ENDPOINT`, `INTERNAL_TOKEN`, `GPU_SSE_HOST` and `GPU_SSE_PORT` from the
host's environment. The
[guide](../embedded/README.md#the-graph) describes each component.

The Rego modules are written into the definition's `policy` component. The files
in [policies](policies) are the same text; `gpu-contracts` includes them, and a
test of the lab's host fails if the two copies differ.

## The crates

[Cargo.toml](Cargo.toml) is a workspace of three crates with one lockfile:

| Package | Depends on | Notes |
|---|---|---|
| `gpu-contracts` | | Shared by everything else. The names of the starting scenarios are `baseline`, `fragmentation` and `regional-boundary`. |
| `gpu-simulator` | `gpu-contracts` | Pure model code; the plugin drives it. |
| `gpu-control` | `gpu-contracts` | Library plus the `gpu-control` executable, with subcommands `init` and `add-data-choices`. |

```sh
cargo test --locked --workspace          # in this directory
```

`./demo check` in [../embedded](../embedded/README.md#checks) runs the same
command in a container. The control crate's PostgreSQL integration tests are
ignored unless you run them against a dedicated `gpu_demo_test` database.

## The plugin

[crates/plugin](crates/plugin) is a standalone crate with its own lockfile,
because it depends on Drasi Core's plugin SDK by path. It provides one factory,
`gpu-lab.continuous-model/telemetry-simulator`, and builds two ways:

| Use | Build | Result |
|---|---|---|
| Linked statically into a host | A path dependency on `gpu-lab`; the host registers `gpu_lab::plugin()` | Part of the host. The lab's own host does this. |
| Loaded by Drasi Server | `cargo build --locked --release --lib --features dynamic-plugin` in `crates/plugin` | A dynamic library (`libgpu_lab.so` on Linux) that exports the plugin. |

```sh
cd crates/plugin
cargo test --locked
```

The tests include the simulator running in a DrasiLib instance between stock
components. The modules are small and each states its purpose at the top:
`rows` (the input rows it keeps), `adapter` (rows to the simulation and back),
`component` (the continuous model), `config` (its two settings, which DrasiLib
derives, so a definition writes none), `output` (its records and snapshots),
`schedule` and `wake` (when the next GPU report is due).

## The UI

[ui](ui) is a React 18 application built with Vite; it needs Node.js 22 or 24.
The control service serves its build output. It depends on two packages from the
sibling `drasi-server` checkout:

| Package | Source | How the UI gets it |
|---|---|---|
| `@drasi/react` | `drasi-server/dev-tools/react` | As the archive `vendor/drasi-react-0.1.0.tgz`, which is not in the repository. |
| `@drasi/example-native-sse` | `drasi-server/examples/native-sse-client` | By path. It provides `NativeSseProvider`, the client of the SSE reaction. |

`./demo up` builds the archive and the UI inside the control service's image
([../embedded/ops/control.Dockerfile](../embedded/ops/control.Dockerfile)). To
work on the UI on your own machine, build the archive first:

```sh
cd ui
mkdir -p vendor
vendor="$(pwd)/vendor"
(cd ../../../../../../drasi-server/dev-tools/react &&
  npm ci --ignore-scripts && npm run build &&
  npm pack --ignore-scripts --pack-destination "$vendor")
npm ci
npm test            # unit and interaction tests (Vitest)
npm run build       # type-check and build into dist/
npm run dev:mock    # the UI on built-in sample data, at http://127.0.0.1:5173
```

`package-lock.json` records the checksum of one build of the archive. The image
build removes that checksum from its copy of the lockfile before `npm ci`,
because an archive packed from source need not match it; a local `npm ci` can
refuse your archive for the same reason.

`npm run dev:mock` uses the sample data in `ui/src/mock`. It talks to no
database and no graph, and exists for layout and interaction work only.

Where things are in `ui/src`:

| File | Contents |
|---|---|
| `main.tsx` | The entry point: connects to instance `gpu-demo`, reaction `gpu-demo-ui`, at `/events/gpu-demo`. |
| `rows.ts` | The nine UI queries, each one's key, and the validation of every row. The live checks use the same file. |
| `App.tsx` | The page and its panels. |
| `runtime.ts` | The component listing behind **System status**. |
| `Architecture.tsx`, `architectureData.ts` | The architecture overview behind the **i** button: explanatory text, not live topology. |
| `labels.ts` | Display names of states, events and reasons. |
