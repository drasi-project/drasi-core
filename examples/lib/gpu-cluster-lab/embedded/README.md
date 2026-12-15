# GPU Cluster Lab: operating and design guide

The GPU Cluster Lab is a small, complete system built on Drasi. A fleet of
simulated GPUs runs inference workloads; a data policy says in which regions
each workload may run; and a Drasi graph keeps a placement plan current as the
fleet, the workloads, the policy or the GPUs' reports change. Everything runs on
one machine with Docker Compose.

The lab shows three things:

- **A graph made of stock components.** The whole graph is one definition,
  [gpu-demo.yaml](../shared/gpu-demo.yaml): a PostgreSQL source, Continuous
  Queries, a Continuous Policy, two Continuous Optimizers, an HTTP reaction and
  an SSE reaction from Drasi Core, plus one plugin written for the lab (the
  telemetry simulator, which stands in for the GPUs).
- **PostgreSQL as the only durable state.** The configuration, the saved plan,
  the decision history and the timeline are rows. The graph derives everything
  else from them and never holds a fact of its own.
- **A closed loop through a reaction.** The graph proposes a plan over HTTP, a
  small control service decides whether to save it, and the saved rows flow back
  into the graph through the source.

This directory holds the launcher ([demo](demo)), the Compose file, the lab's own
host program and the control service's executable. The graph definition, the
plugin, the database schema and the UI are in [../shared](../shared/README.md).
The same definition also runs in the stock Drasi Server; see
[The two hosts](#the-two-hosts).

## Quick start

You need:

- Docker with Compose v2 and BuildKit (the launcher calls `docker compose`).
- `git`, `python3` and a POSIX `sh` on the host. The launcher stages the build
  sources with `git ls-files`.
- The `drasi-core` and `drasi-server` checkouts side by side in one directory,
  under those names. The lab builds from both.
- Loopback ports 5400 and 8080 free (see [Configuration](#configuration) to
  change them).
- Optional: Node.js with npm. When present, the launcher copies packages your npm
  cache already holds into the build context.

```sh
cd drasi-core/examples/lib/gpu-cluster-lab/embedded
./demo up
```

`./demo up` creates `.env` with generated credentials, stages the current
sources of both checkouts (uncommitted changes included) in `.build/runtime-src`,
builds two images, starts the services and waits up to 120 seconds for the lab
to report ready. The first run compiles Drasi Core, Drasi Server and the lab in
release mode, with one Cargo job unless `CARGO_BUILD_JOBS` says otherwise. When
it finishes it prints:

```text
GPU Cluster Lab: http://localhost:5400
Drasi Server UI: http://localhost:8080/ui/?instance=gpu-demo
Compose project: gpu-cluster-lab-<checksum>
```

Open the lab at `http://localhost:5400`. Use `localhost`, not `127.0.0.1`: the
control service accepts browser commands only from the origin in
`PUBLIC_ORIGIN`. The second address is Drasi Server's admin UI over the lab's
instance, where you can inspect every component of the graph.

```sh
./demo status                       # containers and readiness
./demo reset fragmentation          # load another starting scenario
./demo down                         # stop; the database and the graph's store are kept
./demo destroy --confirm gpu-demo   # stop and delete both volumes
```

## The scenario

| Concept | In the lab |
|---|---|
| Region | A `regional_clusters` row: `cluster_id`, `name` and `region` (`westeurope`, `northeurope` or `eastus`). |
| VM | A `host_id` shared by two `gpu_inventory` rows. A VM is also the failure domain of its GPUs. Created with hardware profile `h100-nvl-pair-v1`. |
| GPU | A `gpu_inventory` row: model `NVIDIA H100 NVL`, VM size `Standard_NC80adis_H100_v5`, 81920 MiB of memory, 100 compute units. `scheduling_enabled` takes it in or out of planning. |
| Telemetry settings | A `gpu_telemetry` row per GPU: `powered_on`, `reporting_enabled`, `interval_ms` (250 to 2000, default 1000), `background_compute_units` (default 10) and `background_memory_mib`. They drive the simulator, not the plan directly. |
| Workload | A `workload_requirements` row: a serving profile, a replica count, a data profile, a purpose and `spread_across_domains`. |
| Replica | One copy of a workload on one GPU, identified as `<workload_id>/<replica_index>`. |
| Data profile | A `data_profiles` row: customer, classification (`synthetic` or `restricted`) and the policy rule that governs it. |
| Data policy rule | A `placement_policies` row: the regions, purposes and classifications a customer's data may be processed under. |
| Plan | The `gpu_plan_assignments` rows (one per replica) and the plan stamps on `fleet_state`. |
| Decision | A `placement_decisions` row with its `placement_decision_moves`: why a plan was saved, or why none could be. |

A workload takes its resource needs from its serving profile:

| `profile_id` | Model | Memory per replica (MiB) | Compute units per replica |
|---|---|---:|---:|
| `assistant-v1` | `Qwen/Qwen2.5-32B-Instruct` | 77824 | 55 |
| `chat-v1` | `meta-llama/Llama-3.1-8B-Instruct` | 24576 | 30 |
| `embeddings-v1` | `BAAI/bge-m3` | 4096 | 20 |
| `reranker-v1` | `BAAI/bge-reranker-v2-m3` | 4096 | 25 |

A plan is valid when every replica has exactly one GPU and, on every GPU, the
replicas fit in the memory and compute the GPU's latest report leaves free, use
at most 85 compute units together, run only where the data policy allows, and
(for a workload with `spread_across_domains`) share no VM with another replica of
the same workload. A GPU whose latest report is older than five seconds, or that
has none, has no capacity.

Three starting scenarios are built in ([fixtures.rs](../shared/crates/contracts/src/fixtures.rs)):

| Scenario | Fleet | Workloads (two replicas each) | Data |
|---|---|---|---|
| `baseline` | Region `eu-primary` (`westeurope`): VMs `inference-a`, `inference-b`, `inference-c` | `assistant`, `chat`, `embeddings`, `reranker` | Data profile `demo-open`, purpose `demo` |
| `fragmentation` | The same fleet | `chat-alpha`, `chat-bravo`, `chat-charlie` (all `chat-v1`), one replica per GPU | `demo-open`, `demo` |
| `regional-boundary` | `eu-primary`, plus `eu-recovery` (`northeurope`: `recovery-a`, `recovery-b`) and `us-spare` (`eastus`: `us-a`, `us-b`) | As `baseline` | Data profile `customer-eu-documents`, purpose `customer-support` |

Every scenario carries two policy rules: `demo-permissive` (any region, purpose
`demo`, classification `synthetic`) and `customer-eu-processing` (`westeurope`
and `northeurope`, purpose `customer-support`, classification `restricted`). The
`baseline` scenario starts with this plan:

| VM | GPU 0 | GPU 1 |
|---|---|---|
| `inference-a` | `assistant` replica 0 | `chat` replica 0 |
| `inference-b` | `assistant` replica 1 | `embeddings` replica 0, `reranker` replica 0 |
| `inference-c` | `chat` replica 1, `reranker` replica 1 | `embeddings` replica 1 |

## How it works

```mermaid
flowchart LR
  browser[Browser UI] -->|commands| control
  tools[demo launcher and checks] -->|commands| control
  control[control service<br/>gpu-control, port 5400] -->|SQL| pg[(PostgreSQL<br/>gpu_demo)]
  pg -->|logical replication| source
  subgraph instance [gpu-demo instance, in the drasi service]
    source[postgres<br/>source] --> tables[tables<br/>relay]
    tables --> pairs[placement-pairs] --> policy[policy]
    tables --> simulator[simulator]
    policy --> simulator
    tables --> inputs[placement-gpus<br/>placement-candidates<br/>placement-context]
    simulator --> inputs
    policy --> inputs
    inputs --> solvers[solver<br/>capacity-check]
    solvers --> proposal[placement-proposal]
    proposal --> http[plan-proposals<br/>HTTP reaction]
    tables --> ui[nine ui- queries]
    simulator --> ui
    policy --> ui
    solvers --> ui
    ui --> sse[gpu-demo-ui<br/>SSE reaction, port 8081]
  end
  http -->|POST /internal/placement-proposals| control
  sse -->|events and snapshots| control
  control -->|proxied events, snapshots,<br/>component listing| browser
```

One turn of the loop:

1. A command (from the browser, `./demo` or a check) reaches the control
   service, which validates it and writes rows in one transaction.
2. The `postgres` source receives the committed transaction over logical
   replication. The `tables` relay keeps the current rows of every published
   table and republishes the transaction as one change.
3. `placement-pairs` and `policy` decide, for every workload and region, whether
   the data policy allows the workload there.
4. The `simulator` applies the saved plan, enforces the policy decisions on the
   replicas it runs, and emits a report per GPU on that GPU's interval.
5. `placement-gpus`, `placement-candidates` and `placement-context` turn rows,
   reports and decisions into the optimizer's inputs. `solver` computes a
   complete placement; `capacity-check` solves the same model without policy.
6. `placement-proposal` shapes the solver's answer into one row, and the
   `plan-proposals` reaction posts it to the control service.
7. The control service judges the proposal against the database and either saves
   it as the next plan version with a decision, records a diagnostic decision,
   or records nothing. Saved rows return to step 2.
8. The nine `ui-` queries describe the result. The `gpu-demo-ui` reaction streams
   them, and the control service proxies the stream to the browser.

## Services and ports

[compose.yaml](compose.yaml) defines the services. Both published ports bind to
`127.0.0.1` only.

| Service | Image | Port | What it does |
|---|---|---|---|
| `postgres` | `postgres:16-alpine` | not published | The `gpu_demo` database, with `wal_level=logical`. Data in the `postgres-data` volume. |
| `migrate` | built from [ops/control.Dockerfile](ops/control.Dockerfile) | none | Runs `gpu-control init` once: applies the migrations, sets the reset role's password and loads `baseline` into an empty database. |
| `drasi` | built from [ops/runtime.Dockerfile](ops/runtime.Dockerfile) | host `DRASI_PORT` (8080) to 8080; 8081 inside the Compose network | The lab's host, `gpu-runtime`: the `gpu-demo` instance, Drasi Server's management API and admin UI on 8080, the SSE reaction on 8081. Store in the `runtime-state` volume. |
| `control` | built from [ops/control.Dockerfile](ops/control.Dockerfile) | host `DEMO_PORT` (5400) to 5400 | The control service, `gpu-control`, and the lab's UI as static files. |
| `checks` | `node:24-bookworm-slim` | none | Profile `checks`; started only by `./demo check` to run [ops/live-check.mjs](ops/live-check.mjs). |

`./demo` names the Compose project `gpu-cluster-lab-<checksum of the lab
directory's path>`, so two checkouts never share containers, images or volumes.

## The database

PostgreSQL holds every durable fact. The schema is
[0001_fleet.sql](../shared/migrations/0001_fleet.sql); the role grants are
[0002_roles.sql](../shared/migrations/0002_roles.sql).

| Table | Key | Holds | Written by |
|---|---|---|---|
| `regional_clusters` | `cluster_id` | Regions. | Commands, reset |
| `placement_policies` | `policy_id` | Data policy rules. | Commands, reset |
| `data_profiles` | `data_profile_id` | Data profiles. | Reset, `./demo data-choices` |
| `gpu_inventory` | `gpu_id` | GPUs and the VM each belongs to. | Commands, reset |
| `gpu_telemetry` | `gpu_id` | Each GPU's simulator settings. | Commands, reset |
| `workload_requirements` | `workload_id` | Workloads. | Commands, reset |
| `fleet_state` | `fleet_id` (one row, `demo`) | The loaded `scenario`, `config_revision`, and the saved plan's stamps: `plan_version`, `plan_decision_id`, `plan_config_revision`, `plan_committed_at`. | Triggers, proposals, reset |
| `gpu_plan_assignments` | `workload_id`, `replica_index` | The saved plan: one row per replica with its GPU and the resources it reserves. | Proposals, reset |
| `placement_decisions` | `decision_id` | Decision history; the 64 most recent rows are kept. | Proposals, reset |
| `placement_decision_moves` | `decision_id`, `replica_id` | The replicas a committed decision moved or placed. | Proposals, reset |
| `fleet_events` | `event_id` | The control service's timeline events; the 128 most recent rows are kept. | Proposals, reset |
| `command_receipts` | `operation_kind`, `request_key` | Idempotency receipts of create commands. Not published to the graph. | Commands |

The first eleven tables are in the publication `gpu_demo_publication`
(inserts, updates and deletes) and have `REPLICA IDENTITY FULL`.

**Stamps.** Two counters on `fleet_state` let every result be checked against
the state it was computed for. `config_revision` is incremented by a trigger on
every real change of `regional_clusters`, `placement_policies`, `data_profiles`,
`gpu_inventory` or `workload_requirements` (telemetry settings do not count).
`plan_version` numbers the saved plan; it starts at 0 (no plan) and never
decreases. `plan_config_revision` records the `config_revision` the saved plan
was committed against.

**Rules the database enforces.** Triggers take one advisory lock per
transaction, so writers run one at a time; increment a row's `revision` only
when the row really changes; keep a region's identity and a GPU's hardware and
membership immutable; and bound the fleet (at most 8 regions, 16 GPUs, 8 VMs, 32
workloads, 32 replicas in total, 32 policy rules and 32 data profiles).

| Role | Used by | May write |
|---|---|---|
| `gpu_owner` | `migrate` (`DEMO_OWNER_URL`) | The schema. |
| `gpu_config` | Control service commands (`DATABASE_URL`), `./demo sql` | Configuration tables and `command_receipts`. |
| `gpu_plan` | Control service proposals (`PLAN_DATABASE_URL`) | The plan columns of `fleet_state`, `gpu_plan_assignments`, decisions, moves and events. |
| `gpu_reset` | Scenario reset (`RESET_DATABASE_URL`), `./demo data-choices` | Everything a scenario load replaces. |
| `gpu_reader` | The graph's source | Nothing; it reads the published tables and replicates. |

## The graph

[gpu-demo.yaml](../shared/gpu-demo.yaml) defines the instance `gpu-demo`: one
store, one source, one bootstrap provider, 26 continuous models and two
reactions. Its header comment lists what the definition reads from the
environment.

| Component | Kind | Inputs | Produces |
|---|---|---|---|
| `gpu-db-indexes` (store) | `drasi.state-store/rocksdb` | | RocksDB at `GPU_STATE_DIR`. Holds the source's position and the relay's rows. |
| `postgres` (source) | `drasi.source/postgres-transactions` | publication `gpu_demo_publication` | One change per committed transaction. Each row is a node labeled with its table's name. |
| `postgres-bootstrap` (bootstrap provider) | `drasi.bootstrap-provider/postgres-coordinated` | | The tables' initial rows, handed over to the source's change stream without a gap. |
| `tables` | `drasi.continuous-model/stateful-middleware` | `postgres` | The current rows of every published table (the relay). Its pipeline is empty: it stores and republishes. |
| `placement-pairs` | `drasi.continuous-model/query` | `tables` | `PlacementPair`: one row per workload and region with the policy's inputs and a `context_key` built from the revisions of every row involved. |
| `policy` | `drasi.continuous-model/policy` | `placement-pairs` | `PlacementEligibility`: one decision per pair (`authorization` `allow`, `deny` or `unknown`, with `reasons`). |
| `simulator` | `gpu-lab.continuous-model/telemetry-simulator` | `tables`, `policy` | `GpuSample`, `PolicyEnforcement`, `AppliedPlan` and `fleet_events` records. |
| `placement-gpus` | `drasi.continuous-model/query` | `tables`, `simulator` | `PlacementGpu`: each GPU's free memory and compute, and whether it is `eligible`. |
| `placement-candidates` | `drasi.continuous-model/query` | `tables` | `PlacementCandidate`: every workload and GPU pair whose GPU model the workload accepts. |
| `capacity-evidence` | `drasi.continuous-model/query` | `placement-gpus` | `CapacityEvidence`: all capacities as one list. |
| `policy-evidence` | `drasi.continuous-model/query` | `policy` | `PolicyEvidence`: all policy decisions as one list. |
| `placement-context` | `drasi.continuous-model/query` | `tables`, `capacity-evidence`, `policy-evidence` | `PlacementContext`: the two stamps with both evidence lists. |
| `solver` | `drasi.continuous-model/optimization` | `tables`, `policy`, `placement-gpus`, `placement-candidates`, `placement-context` | `PlacementAssignment`, `PlacementStatus` (with the whole solution and its `provenance`) and `PlacementScenario`. |
| `capacity-check` | `drasi.continuous-model/optimization` | `tables`, `placement-gpus`, `placement-candidates` | `CapacityStatus`: whether capacity alone could place every replica. |
| `placement-proposal` | `drasi.continuous-model/query` | `solver` | `PlacementProposal`: the solver's answer as one row. |
| `plan-view`, `decision-moves`, `fleet-demand`, `policy-rules`, `data-profiles` | `drasi.continuous-model/query` | `tables` | `PlanView`, `DecisionMoves`, `FleetDemand`, `PolicyRules`, `DataProfiles`: lists and totals the UI queries join. |
| nine `ui-` queries | `drasi.continuous-model/query` | see [The UI queries](#the-ui-queries) | The rows the UI shows. |
| `plan-proposals` (reaction) | `drasi.reaction/http` | `placement-proposal` | A `POST` to `PLAN_ENDPOINT` for every added or updated proposal row. |
| `gpu-demo-ui` (reaction) | `drasi.reaction/sse` | the nine `ui-` queries | An event stream at `/events` and a snapshot per query at `/snapshot/<query>`, on port 8081. |

### The relay

`tables` is the only subscriber of the source. The source delivers a committed
transaction as one change, and the relay republishes it as one change, so every
component after it sees a commit whole: the rows of a new plan and the
`fleet_state` row that names its version arrive together. A component added
later, or one that starts again, begins from the relay's current rows.

Only `postgres` and `tables` name the store. Every other component keeps its
state in memory and starts from the current state of its inputs.

### Policy

`placement-pairs` gives the policy one row per workload and region, holding the
workload, its data profile, the profile's policy rule and the region. `policy`
evaluates `data.gpu.eligibility.result` on each row with two Rego modules, which
the definition embeds and [../shared/policies](../shared/policies) also holds:

- `placement.rego` (package `gpu.placement`) denies with `region-not-permitted`,
  `purpose-not-permitted`, `classification-not-permitted` or `customer-mismatch`.
- `eligibility.rego` (package `gpu.eligibility`) wraps it: a row whose context is
  missing or invalid is never authorized; it decides `unknown` with
  `invalid-policy-context`.

Each decision copies its input row, so it carries the `context_key` it was
decided for. Anything that reads a decision can tell whether it is current by
recomputing the key from the rows it holds.

### Capacity and the optimizers

`placement-gpus` gives a GPU capacity only while its latest report is less than
five seconds old: the installed memory minus the reported background memory,
and 85 compute units minus the reported background compute. The query uses
`drasi.trueNowOrLater`, so a GPU loses its capacity when its report expires
without any new input arriving.

`solver` assigns each replica to one GPU. It reads GPUs that are `eligible`,
the workloads, the saved plan, the `allow` decisions and the candidate pairs,
and applies these constraints: `one-gpu-per-replica`, `observed-memory`,
`installed-memory`, `observed-compute`, `planning-compute` (at most 85 units per
GPU), `peak-utilization` and `spread-failure-domains`. It minimizes `moves`
(replicas of the saved plan placed on a different GPU) first, then `peak` (the
highest GPU utilization). It waits 250 ms after an input change (at most 2 s)
before it solves, and a solve may take 2 s.

The solver also re-solves with one VM removed (scenario `worker`) and with one
region removed (scenario `region`), and reports for each whether a complete plan
still exists. `capacity-check` solves the same constraints without the policy
filter, which tells an infeasible fleet apart from one where only the policy
blocks a plan.

Every `PlacementStatus` row carries `provenance`: the `fleet_id`,
`config_revision`, `plan_version`, capacities and policy decisions of the
`PlacementContext` row the solver read. A result is therefore always tied to the
state it was solved for.

### The simulator

`gpu-lab.continuous-model/telemetry-simulator` is the lab's one plugin
([../shared/crates/plugin](../shared/crates/plugin)), built on the Drasi plugin
SDK. The definition writes no settings for it. It reads the rows of eight
tables and the policy decisions from its two inputs, and wakes itself when the
next GPU report is due instead of polling. Its output is volatile: a new
subscriber gets the current records, and a new simulator starts from the current
rows of its inputs.

| Record | Key | Meaning |
|---|---|---|
| `GpuSample` | GPU id | The GPU's latest report: `report_time_ms`, the plan version it ran, managed and background load. A GPU that is powered off or has reporting disabled sends none, so its last report ages out. |
| `PolicyEnforcement` | `<workload_id>/<replica_index>` | One replica's execution: `running`, `suspended` (paused, memory kept) or `fenced` (stopped by policy, resources released), with the reason. |
| `AppliedPlan` | fleet id | How far the saved plan is applied: the applied plan version, an application error if the plan was refused, and `source_ready`. |
| `fleet_events` | `sim/<n>` | Timeline events (`component-status`, `execution-running`, `replica-moved`, `suspended`, `fenced`, `applied`), with the columns of the database table of the same name. The newest 128 are kept. |

The simulator applies a saved plan only as a whole and only when it is valid for
the configuration, capacities and policy decisions it holds. A replica whose
pair is denied is `fenced` (`policy-denied`); one whose decision is missing,
stale or `unknown` is `suspended` (`policy-pending`), or stays `fenced` if it
already was (`waiting-for-current-plan`); one whose workload changed its data
profile or purpose does not run until a new plan covers it
(`new-data-context-requires-plan`). It reports its own state in
`component-status` events: `running`, `awaiting-source-bootstrap`,
`awaiting-policy-bootstrap`, `awaiting-policy`,
`awaiting-source-reauthorization`, `application-rejected`,
`initialization-error`, `unavailable` or `stopped`.

### The UI queries

| Query | Key | Shows |
|---|---|---|
| `ui-gpus` | `gpu_id` | Each GPU's inventory, settings, latest report and `health` (`unknown`, `healthy`, or `unreachable` once the report is five seconds old). |
| `ui-clusters` | `cluster_id` | Each region with its VM count and the number of GPUs with a recent report. |
| `ui-workloads` | `workload_id` | Each workload with its running, ready (confirmed), suspended and fenced replica counts. |
| `ui-placements` | `fleet_id` | The saved plan against what the simulator runs, and `status`: `unknown`, `awaiting-plan`, `blocked`, `awaiting-application`, `awaiting-measurements` or `confirmed`. |
| `ui-status` | `fleet_id` | The scenario, both stamps, `inputs_ready`, and the policy rules and data profiles. |
| `ui-policy` | `id` | Every policy decision by workload and region. |
| `ui-decisions` | `decision_id` | The decision history with each decision's moves. |
| `ui-timeline` | `event_id` | The control service's and the simulator's events. |
| `ui-resilience` | `fleet_id` | The solver's status for the current stamps, the `worker` and `region` loss scenarios, and the capacity-only result. |

A plan is `confirmed` when it is the solver's answer for the current stamps, the
simulator has applied exactly the saved plan version, every replica runs with a
current `allow` decision, and every replica's GPU has sent a report for that
plan version that is newer than the replica's last change of state and less than
five seconds old. The status is `awaiting-plan` while the solver's complete
answer places a replica differently from the saved plan, or the saved plan was
committed against an older `config_revision`: the control service is about to
save a new plan version.

## The placement loop

`placement-proposal` returns one row whenever the solver's status carries
provenance. The `plan-proposals` reaction posts that row as JSON to
`POST /internal/placement-proposals`:

| Field | Meaning |
|---|---|
| `status` | The optimizer's status: `optimal`, `infeasible`, `unbounded`, `limit` or `error`. |
| `detail` | The solver's own text for a status other than `optimal`. |
| `scheduling_signature` | The optimizer's signature of its inputs. |
| `config_revision`, `plan_version` | The stamps the solver solved against. |
| `assignments` | The solution: `workload_id`, `replica_index` and `gpu_id` per replica. |
| `capacities` | The GPU capacities the solver read. |
| `policy` | The policy decisions the solver read. |

The control service evaluates the proposal against the database in one
transaction under the fleet's advisory lock
([proposal.rs](../shared/crates/control/src/proposal.rs)) and always answers a
readable proposal with `200` and
`{"outcome": ..., "decision_id": ..., "plan_version": ...}`:

| `outcome` | When | What is written |
|---|---|---|
| `superseded` | The proposal's stamps differ from `fleet_state`. | Nothing. |
| `waiting` | The stamps match but the policy decisions are not one current, complete set for the configuration; or the solution does not cover every required replica, names an unknown workload or GPU, or is not valid for the current inputs. | Nothing. A later proposal follows when the graph has caught up. |
| `current` | The solution equals the saved plan, and the saved plan was committed against this `config_revision`. | Nothing. |
| `committed` | The solution is valid and differs from the saved plan, or the saved plan was committed against an older `config_revision`. | The plan rows that differ, `plan_version + 1` on `fleet_state`, a `committed` decision with its moves, and a `committed` event. |
| `infeasible` | The status is `infeasible`. | A `diagnostic` decision (reason `no-complete-plan`) and an `infeasible` event. The saved plan stays. |
| `unknown` | Any other status. | A `diagnostic` decision (reason `solver-unknown`) and a `solver-unknown` event. The saved plan stays. |

A diagnostic decision is recorded once: if the most recent decision already has
the same stage, outcome, `config_revision` and `scheduling_signature`, the
service answers with that decision's id and writes nothing. The service never
saves a partial plan.

Delivery is the HTTP reaction's. It sends `INTERNAL_TOKEN` as a bearer token and
waits 5 s for an answer. A connection failure, a timeout, or a `5xx`, `408`,
`409`, `425` or `429` answer is transient: the graph retries the proposal in
place with exponential backoff up to 30 s. Any other `4xx` answer is permanent,
and `onPermanentFailure: skip` drops that proposal so the next one can be
delivered. The service judges every delivery
against the database, so a proposal delivered twice changes nothing the second
time: one that was committed is `superseded`, because the plan version has moved
on, and a diagnostic one is answered with the decision already recorded.

## Readiness and component health

`GET /health/ready` on the control service answers `200` only when the graph
runs and shows the database's current state as settled. The service reads the
management API's listing of the running graph, then six UI queries' snapshots
from the SSE reaction, then the `fleet_state` row
([readiness.rs](../shared/crates/control/src/readiness.rs)). The lab is ready
when:

- the listing shows the graph running and every source, continuous model and
  reaction in state `Running`;
- `ui-status` has one row with `inputs_ready` true, the database's
  `config_revision` and `scenario`, and the `scheduling_signature` of the
  solver's answer for the current stamps;
- `ui-resilience` has status `current` and the same `scheduling_signature`;
- every `ui-policy` row is current and decides `allow` or `deny`;
- no workload in `ui-workloads` has suspended replicas; and
- either `ui-placements` carries the same `scheduling_signature`, is `confirmed`
  for the database's `plan_version`, and every workload has all its replicas
  ready; or `ui-resilience` reports the placement `infeasible` and
  `ui-decisions` holds a `diagnostic`, `infeasible` decision for the current
  `config_revision` and the same `scheduling_signature`.

A ready answer is
`{"ready": true, "scenario": ..., "plan_version": ..., "config_revision": ...}`.
Otherwise the service answers `503` with code `GRAPH_NOT_READY` and the first
unmet condition. `./demo up`, `./demo wait` and `./demo status` call this route.

The UI's **System status** dialog shows the same listing: every component of
the instance with its lifecycle state, read every five seconds from Drasi's
management API (`/api/v1/instances/gpu-demo/runtime`) through the control
service. The Drasi Server UI shows it too.

## The control service

`gpu-control` ([control/main.rs](control/main.rs), with its logic in
[../shared/crates/control](../shared/crates/control)) is the only writer of the
database and the only thing the browser talks to.

| Route | Purpose |
|---|---|
| `GET /health/live` | Liveness. |
| `GET /health/ready` | Readiness, as above. |
| `GET /api/csrf` | The token a browser sends back in `x-csrf-token`. |
| `POST /api/:kind` | Create a row of `clusters`, `hosts` (a VM with two GPUs), `gpus` or `workloads`. Needs an `idempotency-key` header; answers `201`. A repeated key with the same body is answered `200` with the first answer's body. |
| `PATCH /api/:kind/:id` | Change a row of `gpus`, `workloads` or `policies`. Body: `{"expected_revision": ..., "changes": {...}}`. |
| `DELETE /api/:kind/:id` | Delete a row of `gpus` or `workloads`. The `If-Match` header holds the expected revision. |
| `PATCH /api/gpus/:id/telemetry` | Change one GPU's telemetry settings. |
| `PATCH /api/:kind/:id/telemetry` | Change the telemetry settings of every GPU of one of `hosts` or `regions`. Body: `{"gpu_revisions": {...}, "changes": {...}}`. |
| `POST /api/demo/presets/:name` | Load a scenario (see [Scenarios and reset](#scenarios-and-reset)). |
| `POST /internal/placement-proposals` | The graph's proposals. |
| `GET /events/gpu-demo` | The SSE reaction's event stream, proxied. |
| `GET /snapshot/:alias` | The SSE reaction's snapshot of one of the nine UI queries. |
| `GET /api/v1/instances/gpu-demo/*path` | Read-only proxy of the management API, limited to `runtime`, `reactions/gpu-demo-ui`, and `continuous-models/<ui query>` with its `status`. |
| anything else | The UI's static files. |

**Authorization.** A command is accepted with `Authorization: Bearer
<INTERNAL_TOKEN>` and no `Origin` header (the launcher and the checks), or from
a browser whose `Origin` equals `PUBLIC_ORIGIN` and whose `x-csrf-token` matches.
`/internal/placement-proposals` accepts only the bearer token and refuses any
request that carries an `Origin`.

**Optimistic concurrency.** Every editable row has a `revision`. A change names
the revision it was made against; if the row has moved on, the answer is `409`.
A group telemetry change names the revision of every member GPU and fails as a
whole if the membership or any revision changed.

| Status | `code` | Meaning |
|---|---|---|
| 400 | `INVALID_REQUEST` | The body cannot be read. |
| 403 | `FORBIDDEN` | Authorization failed. |
| 404 | `NOT_FOUND` | No such row, or a read route that is not exposed. |
| 409 | `REVISION_CONFLICT` | A stale revision, changed membership, or an idempotency key reused for different content. |
| 422 | `INVALID_REQUEST` | An unknown or immutable field, a value out of range, or a database constraint. |
| 503 | `OPERATION_FAILED`, `RESET_FAILED`, `GRAPH_NOT_READY` | The service or the graph could not complete the request. |

## Scenarios and reset

`./demo reset [baseline|fragmentation|regional]` (or **Reset scenario** in the
UI) calls `POST /api/demo/presets/:name`; `regional` is short for
`regional-boundary`. A reset is one database transaction: it deletes the
decisions, moves, events, plan rows and configuration, inserts the scenario with
new GPU and workload identities, saves the scenario's plan as the next plan
version with a `committed` decision (reason `fixture-setup`) and a
`scenario-loaded` event. Plan versions keep increasing across resets.

The graph is not stopped or rebuilt. It receives the reset as one change, like
any other commit. The service then waits up to 120 seconds for readiness and
answers `{"status": "ready", "scenario": ..., "plan_version": ...,
"config_revision": ...}` with the stamps the lab became ready at, or `503` with
`RESET_FAILED`.

`./demo data-choices` adds the two built-in policy rules and data profiles to a
database that lacks them, without touching anything else.

## The UI

The UI ([../shared/ui](../shared/ui)) is a React application served by the
control service. It subscribes to the nine UI queries through the SSE reaction
and holds no state of its own beyond what the queries deliver.

| Part of the page | Reads | What you can do |
|---|---|---|
| Header | `ui-status` | Pick a **Starting scenario** and **Reset scenario**; open **System status**, **Global analysis**, **Data policy**, **Help** and the architecture overview (the **i** button). |
| Workloads | `ui-workloads`, `ui-policy` | **Add workload**, **Edit workload** and **Delete**; open a workload's policy decisions by destination. |
| Regions | `ui-clusters`, `ui-gpus`, `ui-placements` | See regions, VMs and GPU cards with their replicas and reports. Per region: **Add ready VM**, **Simulate region failure**, **Restore region**. Per VM: **Power off VM**, **Restore VM**. Per GPU: pause or resume reports, simulate a failure, edit the background load, exclude it from plans, remove it. |
| Activity | `ui-timeline` | Follow the events of the control service and the simulator. |
| Global analysis | `ui-placements`, `ui-decisions`, `ui-resilience` | **Placement plan** with decision details, and **Recovery after failures** (what happens if one more VM or an entire region fails). |
| Data policy | `ui-status` | View and edit the shared policy rules. |
| System status | `ui-status` and the runtime listing | The stamps and every component's lifecycle state. |

The controls are disabled while a command is pending, while the event stream is
stale, or while `ui-status` reports `inputs_ready` false.

## The two hosts

A host is the program that loads the plugins and runs the definition. The lab
has two, and they run the same file.

| | The lab's own host | Stock Drasi Server |
|---|---|---|
| Where | This directory: [src/main.rs](src/main.rs), package `gpu-runtime` | [drasi-server/examples/gpu-cluster-lab/server](../../../../../drasi-server/examples/gpu-cluster-lab/server/README.md) |
| Plugins | Linked statically | Loaded as dynamic libraries from a plugins directory |
| Definition | Compiled in from `../shared/gpu-demo.yaml` | Named by `definitionFile` in `server.yaml` |
| Launcher | `./demo` here | `./demo` there, which runs this launcher with one Compose overlay |

`gpu-runtime` embeds DrasiLib. It registers the plugins the definition names,
builds the instance, and serves Drasi Server's management API (read-only) under
`/api/v1`, the admin UI under `/ui` and `GET /health` on `LISTEN_ADDRESS`
(default `0.0.0.0:8080`). It contains no lab logic: everything the lab does is
in the graph, the database and the control service.

Both hosts turn on predictable component IDs. A component's ID is then the same
on every start, which is how the source finds its replication slot and the relay
finds its rows in the store again. The source creates and owns the slot
(`slotOwnership: managed`). After a restart the source continues from its saved
position, the relay still holds the tables' rows, and the other components start
from them. PostgreSQL keeps the changes the slot has not confirmed for as long
as the `drasi` service is stopped.

If the slot is dropped while the store still holds a position, the source
refuses to start instead of continuing without the changes it missed, and the lab
does not become ready. `./demo destroy --confirm gpu-demo` deletes the database
and the store together; the next `./demo up` starts from an empty database.

## Launcher commands

Run [demo](demo) from this directory. Every command acts on this checkout's
Compose project only.

| Command | Effect |
|---|---|
| `./demo configure` | Create `.env` with generated credentials if it is missing. |
| `./demo up` | Configure, stage sources, build, start and wait for readiness. Keeps an existing database. |
| `./demo down` | Stop and remove the containers. Keeps both volumes. |
| `./demo build [service...]` | Stage sources and build images without starting them. |
| `./demo status` | List the containers and print the readiness answer; non-zero when not ready. |
| `./demo wait [--timeout N]` | Wait for readiness, 120 seconds by default. |
| `./demo logs [service...]` | Follow service logs. |
| `./demo sql` | Open `psql` on `gpu_demo` as `gpu_config`. |
| `./demo reset [scenario]` | Load `baseline` (default), `fragmentation`, or `regional` / `regional-boundary`. |
| `./demo data-choices` | Add missing built-in policy rules and data profiles. |
| `./demo check [mode]` | Run a check; see below. |
| `./demo destroy --confirm gpu-demo` | Stop and delete the database and the graph's store. |

## Checks

`./demo check` takes at most one mode. The checks that need a running lab use
the lab `./demo up` started. The isolated checks create a Compose project of
their own from the images `./demo up` or `./demo build` built, and remove it
with its volumes afterwards; build before running them.

| Command | Runs against | What it does |
|---|---|---|
| `./demo check` | No deployment | `cargo test --locked --workspace` in `../shared` inside a `rust:1.95-bookworm` container: the contracts, simulator and control service crates. |
| `./demo check --smoke` | The running lab, read-only | Readiness; one instance; the listed components running in their roles; the definition's shape (only `tables` subscribes to `postgres`, only `placement-proposal` feeds `plan-proposals`); rows from all nine UI queries; a confirmed plan; one SSE frame. |
| `./demo check --admin-ui` | The running lab, read-only | [ops/check-admin-ui.mjs](ops/check-admin-ui.mjs): the admin UI's page and assets, the component listings read by name and by ID, the source's settings, a UI query snapshot and the runtime listing. |
| `./demo check --errors` | The running lab, read-only | The smoke check, then requests that must be refused (authorization, origin, stale revisions, invalid fields, unknown ids, unreadable proposals, read routes that are not exposed), confirming that nothing changed. |
| `./demo check --concurrency` | The running lab; **resets it** | Competing changes of one revision, repeated and conflicting idempotency keys, and receipts after a reset. |
| `./demo check --commands` | The running lab; **resets it** | Workload create, scale, update and delete; an empty workload set; an empty fleet; and the policy lifecycle, each followed to a confirmed plan or a recorded infeasibility. |
| `./demo check --runbook` | The running lab; **resets it** | The scenario walk: a command's full feedback loop, fragmentation, loss protection, missing reports and the five-second deadline, VM failure, regional recovery, policy revocation, and every scenario reset. |
| `./demo check --restart` | An isolated project | Stops every service, verifies each exited cleanly, starts again, and verifies the saved plan, identities, settings, the replication slot's name and the command receipts are unchanged and the plan is confirmed from new reports. |
| `./demo check --proposal-recovery` | An isolated project | [ops/check-proposal-recovery.mjs](ops/check-proposal-recovery.mjs) puts a fault proxy between `plan-proposals` and the control service (`drop-after-commit`, `reject-before-commit`, `reject-all`) and verifies that no plan is lost and none is saved twice. |
| `./demo check --postgres-input` | An isolated project with an empty database | [ops/check-postgres-input.py](ops/check-postgres-input.py): a transaction that writes two tables reaches the UI queries as one change; commits made while the runtime is stopped or killed arrive after it starts; the slot survives restarts and a reset; a runtime whose slot was dropped refuses to continue. |
| `./demo check --postgres-mutations` | An isolated copy of the running lab's database | [ops/check-postgres-mutations.py](ops/check-postgres-mutations.py) applies SQL changes as `gpu_config` and compares the UI queries with the database after each: power recovery, no-op and rolled-back transactions, workload lifecycle, metadata updates, report expiry, background load, power cycles, a restart with an infeasible fleet, and policy re-authorization. Options: `--snapshot`, `--runtime-image`, `--evidence`. |
| `./demo check --functional` | Isolated projects | `--postgres-input`, `--proposal-recovery`, `--restart` and `--runbook`. |
| `./demo check --acceptance` | Isolated projects | `--postgres-input`, `--proposal-recovery`, then one project that runs the restart check followed by the errors, concurrency, commands and runbook checks. |

A failed isolated check leaves its evidence (service logs, UI query snapshots,
the component listing, image ids) in `.build/<project>/` and prints the path.
`--postgres-mutations` always writes its evidence directory, and exits non-zero
when a case fails or when it records a recovery finding in `findings.json`. The
dumps and logs under `.build/` can contain the lab's data and credentials; the
directory is ignored by git.

## Configuration

`./demo configure` writes `.env` (mode 600) once. Do not commit it, and do not
delete it while the database volume exists: the database roles keep the
passwords it holds.

| `.env` key | Purpose |
|---|---|
| `OWNER_PASSWORD`, `CONFIG_PASSWORD`, `PLAN_PASSWORD`, `REPLICATION_PASSWORD`, `RESET_PASSWORD` | Passwords of the five database roles. |
| `INTERNAL_TOKEN` | The bearer token of the `plan-proposals` reaction, the launcher and the checks. |
| `DEMO_PORT` | Host port of the lab, 5400. Also sets `PUBLIC_ORIGIN`. |
| `DRASI_PORT` | Optional. Host port of the Drasi API and admin UI, 8080 when unset. |

The definition reads these from the `drasi` service's environment:

| Variable | Value in Compose | Purpose |
|---|---|---|
| `PGHOST`, `PGPORT` | `postgres`; port 5432 when unset | The database the source reads. |
| `REPLICATION_PASSWORD` | from `.env` | Password of `gpu_reader`. |
| `GPU_STATE_DIR` | `/var/lib/gpu-runtime` (set in the image) | Directory of the RocksDB store. |
| `PLAN_ENDPOINT` | `http://control:5400/internal/placement-proposals` | Where `plan-proposals` posts. |
| `INTERNAL_TOKEN` | from `.env` | The reaction's bearer token. |
| `GPU_SSE_HOST`, `GPU_SSE_PORT` | `0.0.0.0` and 8081 when unset | Where the SSE reaction listens. |
| `LISTEN_ADDRESS` | `0.0.0.0:8080` when unset | Read by `gpu-runtime`, not by the definition. |
| `RUST_LOG` | `gpu_runtime=info,drasi_lib=info,drasi_reaction_sse=warn` | Log filter. |

The control service reads:

| Variable | Value in Compose | Purpose |
|---|---|---|
| `DATABASE_URL`, `PLAN_DATABASE_URL`, `RESET_DATABASE_URL` | connections as `gpu_config`, `gpu_plan`, `gpu_reset` | One pool per role. |
| `DRASI_API_URL` | `http://drasi:8080` | The management API it proxies. |
| `DRASI_SSE_URL` | `http://drasi:8081/events` | The SSE reaction's stream; snapshots are read from the same host. |
| `PUBLIC_ORIGIN` | `http://localhost:${DEMO_PORT:-5400}` | The only browser origin whose commands are accepted. |
| `INTERNAL_TOKEN` | from `.env` | The bearer token it accepts. |
| `LISTEN_ADDRESS` | `0.0.0.0:5400` | Where it listens. |
| `DEMO_OWNER_URL`, `RESET_PASSWORD` | set on `migrate` only | Read by `gpu-control init`. |

The launcher and the image builds read:

| Variable | Purpose |
|---|---|
| `GPU_LAB_PROJECT_SUFFIX` | Appended to the Compose project name. Lower-case letters, digits, `-` and `_`. |
| `GPU_LAB_COMPOSE_OVERLAY` | One more Compose file, applied after `compose.yaml` in every Compose call. The Drasi Server version sets both. |
| `CARGO_BUILD_JOBS` | Cargo jobs in the image builds; 1 when unset. |
| `NPM_REGISTRY` | The npm registry of the image builds. |

## Development

The lab's Rust code is in four places, each with its own lockfile.
[rust-toolchain.toml](../rust-toolchain.toml) pins Rust 1.95.0.

| Location | Contents | Tests |
|---|---|---|
| [../shared](../shared/README.md) (workspace) | `gpu-contracts`, `gpu-simulator`, `gpu-control` | `./demo check`, or `cargo test --locked --workspace` in `../shared` |
| [../shared/crates/plugin](../shared/crates/plugin) | `gpu-lab`, the simulator plugin | `cargo test --locked` in that directory |
| This directory | `gpu-runtime`, the lab's host | `cargo test --locked` here |
| [ops](ops) | The launcher's helper scripts | `python3 -m unittest discover -s ops -p 'test_*.py'` here |

The host's tests ([src/tests.rs](src/tests.rs)) need no database. They compile
the definition with the linked plugins, check that the Drasi Server
configuration names the same file and that the embedded Rego modules equal
[../shared/policies](../shared/policies), and run the whole loop on a scenario's
rows fed through an application source, with proposals judged by the control
service's own evaluation.

The control crate has PostgreSQL integration tests that are ignored by default.
They need a database named `gpu_demo_test` with the lab's roles, and
`DEMO_TEST_OWNER_URL`, `DEMO_TEST_CONFIG_URL`, `DEMO_TEST_PLAN_URL` and
`DEMO_TEST_RESET_URL`. Do not point them at the lab's database.

Running `gpu-runtime` outside the image requires `drasi-server/ui` to be built
first: the program refuses to start without the admin UI's assets.

For UI work see [../shared/README.md](../shared/README.md#the-ui).

## Known limitations

- **A failed component shows no error text.** Drasi Server's runtime listing
  reports a failed component without its error message, so **System status**
  shows "Failed" with no explanation. Read the cause in `./demo logs drasi`.
- **Both checkouts are required.** The UI build uses the React SDK in
  `drasi-server/dev-tools/react` and the SSE client in
  `drasi-server/examples/native-sse-client` (package `@drasi/example-native-sse`),
  and the host links `drasi-server` as a library. `drasi-core` and
  `drasi-server` must be side by side.
- **The lab is for one machine.** The SSE reaction accepts unauthenticated
  requests and is reachable only inside the Compose network; the database
  connection does not use TLS; both published ports bind to loopback.
- **The fleet is simulated.** GPU reports, replica execution and policy
  enforcement come from the simulator plugin. The lab does not schedule real
  workloads.
- **The decision history and the timeline are bounded.** The database keeps the
  64 most recent decisions and the 128 most recent control service events. The
  simulator keeps its 128 most recent events in memory, so they do not survive a
  restart of the `drasi` service.

## Further reading

- [../shared/README.md](../shared/README.md): the shared files in detail.
- [The Drasi Server version](../../../../../drasi-server/examples/gpu-cluster-lab/server/README.md).
- [The original specification](../shared/docs/gpu-cluster-demo.md) and its
  [runbook](../shared/docs/gpu-cluster-demo-runbook.md). The implementation's
  architecture differs from them; this guide describes the lab as it is.
- Component references in Drasi Core:
  [PostgreSQL source](../../../../components/sources/postgres/README.md),
  [Continuous Middleware](../../../../components/continuous-models/middleware/README.md),
  [Continuous Query](../../../../components/continuous-models/query/README.md),
  [Continuous Policy](../../../../components/continuous-models/policy/README.md),
  [Continuous Optimizer](../../../../components/continuous-models/optimizer/README.md),
  [HTTP reaction](../../../../components/reactions/http/README.md),
  [SSE reaction](../../../../components/reactions/sse/README.md) and the
  [glossary](../../../../docs/glossary.md).
