# GPU Cluster Lab

A complete, runnable example of continuous decision-making with Drasi. A fleet
of simulated GPUs runs inference workloads, a data policy says in which regions
each workload may run, and a Drasi graph keeps a placement plan current as the
fleet, the workloads, the policy or the GPUs' reports change. A browser UI shows
the result live.

The design in three sentences:

- **PostgreSQL holds every durable fact**: the configuration, the saved plan, the
  decision history and the timeline.
- **The graph is one definition**, [shared/gpu-demo.yaml](shared/gpu-demo.yaml),
  made of stock Drasi components (a PostgreSQL source with its bootstrap
  provider, a Continuous Middleware relay, Continuous Queries, a Continuous
  Policy, two Continuous Optimizers, an HTTP reaction and an SSE reaction) and
  one plugin written for the lab: a telemetry simulator that stands in for the
  GPUs.
- **The loop closes through a reaction**: the graph posts each placement proposal
  to a small control service, which decides whether to save it; the saved rows
  come back to the graph through the source.

## Run it

You need Docker with Compose v2, `git`, `python3`, and the `drasi-core` and
`drasi-server` checkouts side by side in one directory.

```sh
cd drasi-core/examples/lib/gpu-cluster-lab/embedded
./demo up
```

When the launcher reports ready, open the lab at `http://localhost:5400` and
Drasi Server's admin UI over the lab's instance at
`http://localhost:8080/ui/?instance=gpu-demo`. `./demo down` stops the lab and
keeps its data.

The [operating and design guide](embedded/README.md) covers prerequisites, the
scenario, every component of the graph, the database, the control service, the
launcher's commands, the checks, configuration and known limitations.

## Layout

| Path | Contents |
|---|---|
| [embedded/](embedded/README.md) | What runs the lab: the launcher `demo`, `compose.yaml`, the image builds and check scripts in `ops/`, the lab's own host `gpu-runtime` (`src/`), and the control service's executable (`control/`). |
| [shared/](shared/README.md) | What the lab is: the graph definition, the simulator plugin, the domain and control service crates, the database migrations, the Rego policies and the UI. |
| `rust-toolchain.toml` | The Rust version the lab builds with. |

## Two hosts, one definition

The same definition runs in two programs:

| Version | Host | Where |
|---|---|---|
| The lab's own host | `gpu-runtime`, a program that embeds DrasiLib and links the plugins statically | [embedded/](embedded/README.md) |
| Drasi Server | The stock `drasi-server`, which loads the same plugins as dynamic libraries | [drasi-server/examples/gpu-cluster-lab/server](../../../../drasi-server/examples/gpu-cluster-lab/server/README.md) |

Everything else (PostgreSQL, the control service, the UI, the launcher and the
checks) is the same in both. The Drasi Server version is a launcher that runs
this lab's launcher with one Compose overlay.

Each version, and each checkout path, gets its own Compose project, images and
volumes, so they can run side by side if their host ports differ.

## What to read next

- [embedded/README.md](embedded/README.md): run, operate and understand the lab.
- [shared/README.md](shared/README.md): the shared files, the crates and the UI.
- [shared/docs/gpu-cluster-demo.md](shared/docs/gpu-cluster-demo.md) and
  [shared/docs/gpu-cluster-demo-runbook.md](shared/docs/gpu-cluster-demo-runbook.md):
  the original specification and its runbook. The implementation's architecture
  differs from them.
