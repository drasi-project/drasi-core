import { queryIds } from './rows';
import { runtimePath } from './runtime';

// The architecture page's content. architectureData.test.ts checks it against the lab's graph definition
// (shared/gpu-demo.yaml): every component a node names, every connection an edge names and every query text
// shown here is in that file, and no component or connection of that file is left out.

// Query text exactly as the definition has it.
const capacityQuery = `MATCH (g:gpu_inventory)-[:GPU_CLUSTER]->(c:regional_clusters)
OPTIONAL MATCH (g)-[:GPU_SAMPLE]->(s:GpuSample)
WITH g, c, s,
     CASE WHEN s IS NULL THEN false
          ELSE NOT drasi.trueNowOrLater(
              datetime.realtime().epochMillis >= s.report_time_ms + 5000,
              datetime({epochMillis: s.report_time_ms + 5000})) END AS fresh
WITH g, c, fresh,
     CASE WHEN fresh THEN g.memory_mib - s.background_memory_requested_mib ELSE 0 END AS memory,
     CASE WHEN fresh THEN 85 - s.background_compute_units ELSE 0 END AS compute
RETURN g.gpu_id AS gpu_id, g.host_id AS host_id, c.cluster_id AS cluster_id, c.region AS region,
       g.memory_mib AS installed_memory_mib,
       CASE WHEN memory > 0 THEN memory ELSE 0 END AS memory_mib,
       CASE WHEN compute > 0 THEN compute ELSE 0 END AS compute_units,
       g.scheduling_enabled = true AND fresh AS eligible
`;
const proposalQuery = `MATCH (s:PlacementStatus)
WHERE s.provenance IS NOT NULL
RETURN s.provenance.fleet_id AS fleet_id, s.status AS status, s.detail AS detail,
       s.signature AS scheduling_signature,
       s.provenance.config_revision AS config_revision,
       s.provenance.plan_version AS plan_version,
       s.provenance.capacities AS capacities, s.provenance.policy AS policy,
       s.solution AS assignments
`;
const statusQuery = `MATCH (f:fleet_state)
OPTIONAL MATCH (a:AppliedPlan)
OPTIONAL MATCH (c:PlacementProposal)
OPTIONAL MATCH (r:PolicyRules)
OPTIONAL MATCH (d:DataProfiles)
WITH f, a, c, r, d,
     c.config_revision = f.config_revision AND c.plan_version = f.plan_version AS solved
RETURN f.fleet_id AS fleet_id, toString(f.config_revision) AS config_revision,
       toString(f.plan_version) AS plan_version, f.scenario AS scenario,
       coalesce(a.source_ready, false) AS inputs_ready,
       CASE WHEN solved THEN c.scheduling_signature ELSE '' END AS scheduling_signature,
       coalesce(r.rules, []) AS policy_rules, coalesce(d.profiles, []) AS data_profiles,
       CASE WHEN solved AND a.source_ready = true
         AND a.config_revision = toString(f.config_revision) THEN true ELSE false END AS policy_rules_current
`;

export type ArchitectureNode = {
  id: string;
  kind: 'client' | 'service' | 'source' | 'query' | 'continuous-model' | 'reaction';
  label: string;
  title: string;
  summary: string;
  x: number;
  y: number;
  // The components of the graph definition this node stands for; none for what runs outside the graph.
  components: readonly string[];
  implementation: string;
  detail: string;
  input: string;
  output: string;
  example: string;
  note: string;
  queryIds?: readonly string[];
  schema?: string;
};

export type ArchitectureEdge = {
  id: string;
  kind: 'graph' | 'rows' | 'transport';
  sources: string[];
  targets: string[];
  // The connections of the graph definition this edge stands for, each as [producer, subscriber]; none for
  // HTTP, SQL and replication outside the graph.
  connections: readonly (readonly [string, string])[];
  // The main path and every branch end in an arrow at a target; a feeder joins the main path from another source.
  path: string;
  branches?: string[];
  feeders?: string[];
  title: string;
  implementation: string;
  detail: string;
  schema: string;
  changes: string;
  note: string;
};

// The published tables, in the order the source lists them, with what each holds.
export const databaseTables = [
  ['regional_clusters', 'configuration'], ['placement_policies', 'configuration'], ['data_profiles', 'configuration'],
  ['gpu_inventory', 'configuration'], ['gpu_telemetry', 'configuration: simulated background load, power and reporting'],
  ['workload_requirements', 'configuration'], ['fleet_state', 'config_revision, plan_version and the saved plan\'s stamps'],
  ['gpu_plan_assignments', 'the saved plan, one row per replica'], ['placement_decisions', 'decision history'],
  ['placement_decision_moves', 'each decision\'s moves'], ['fleet_events', 'the control service\'s timeline events'],
] as const;

const planningQueries = ['placement-gpus', 'placement-candidates', 'capacity-evidence', 'policy-evidence', 'placement-context'] as const;
const supportQueries = ['plan-view', 'decision-moves', 'fleet-demand', 'policy-rules', 'data-profiles'] as const;
const reading = (producer: string, subscribers: readonly string[]) => subscribers.map(subscriber => [producer, subscriber] as const);

const graphNote = 'A source or continuous model publishes graph changes: inserts, updates and deletes of labeled nodes. The fields shown are selected properties, not a wire format.';
const rowNote = 'A query publishes each result row as a node whose properties are the RETURN aliases, under the label its definition names. Independent queries are not one atomic snapshot of the fleet.';

export const architectureNodes: ArchitectureNode[] = [
  {
    id: 'browser', kind: 'client', label: 'BROWSER', title: 'React dashboard',
    summary: 'Workloads, GPUs and allocations.', x: 135, y: 95, components: [],
    implementation: 'React 18 · @drasi/react · server-sent events and HTTP through the control service',
    detail: 'Shows the nine dashboard queries and sends edits as commands. Every row is validated before it is shown, and the page derives nothing the queries did not return. A row is current when its config_revision equals the status row\'s; the plan is current when the saved plan\'s version equals the status row\'s plan_version.',
    input: `One snapshot and a stream of changes per ui-* query; the component listing from ${runtimePath} while the page is visible.`,
    output: 'Commands that name the revision they were based on; a create carries an idempotency key.',
    example: 'Editing a workload sends PATCH /api/workloads/{id} with the revision the form was opened with; if the row changed meanwhile, the command is refused.',
    note: 'The dashboard never writes a plan and never calls the optimizer. System status shows each component\'s lifecycle state as the runtime lists it.',
  },
  {
    id: 'control', kind: 'service', label: 'HTTP SERVICE', title: 'Control service',
    summary: 'Commands, plan decisions, proxy.', x: 405, y: 95, components: [],
    implementation: 'Rust · axum · sqlx · the only writer of the database',
    detail: 'Validates commands and commits each as one PostgreSQL transaction. It receives every plan proposal and decides what it means: save it as the next plan version, record that no complete plan fits or that the solver could not tell, wait for the next proposal when this one names a workload or GPU the database does not have, or ignore it because the configuration or the plan has moved on. It also proxies the dashboard\'s read routes, so the browser talks to one origin.',
    input: 'Commands from the browser; plan proposals from the plan-proposals reaction at POST /internal/placement-proposals.',
    output: `SQL transactions; proxied snapshots (/snapshot/{query}), events (/events/gpu-demo) and the component listing (${runtimePath}).`,
    example: 'A proposal solved against config_revision 7 arrives after revision 8 was committed: it is superseded, and nothing is recorded.',
    note: 'A proposal becomes the saved plan only here, in one transaction that also records the decision, its moves and a timeline event. The graph never writes to the database.',
    schema: 'POST   /api/{kind}                    create\nPATCH  /api/{kind}/{id}               edit (expected_revision)\nDELETE /api/{kind}/{id}               remove (If-Match: revision)\nPATCH  /api/gpus/{id}/telemetry       simulated load, power, reporting\nPOST   /api/demo/presets/{name}       load a starting scenario\nPOST   /internal/placement-proposals  from the plan-proposals reaction\nGET    /events/gpu-demo               proxied event stream\nGET    /snapshot/{query}              proxied snapshot\nGET    /api/v1/instances/gpu-demo/runtime  proxied component listing',
  },
  {
    id: 'database', kind: 'service', label: 'DURABLE STATE', title: 'PostgreSQL',
    summary: 'Every durable fact.', x: 675, y: 95, components: [],
    implementation: 'PostgreSQL 16 · database gpu_demo · publication gpu_demo_publication',
    detail: 'Holds everything that must survive a restart: the configuration, the saved plan (fleet_state and gpu_plan_assignments), the decision history and the control service\'s timeline events. A trigger increments fleet_state.config_revision on every configuration change, and fleet_state.plan_version numbers the saved plan.',
    input: 'Transactions from the control service only.',
    output: 'One consistent snapshot, then every committed transaction, to the postgres source.',
    example: 'Saving plan v4 replaces the gpu_plan_assignments rows, sets fleet_state.plan_version to 4 and inserts the decision, its moves and a "committed" event, all in one transaction.',
    note: 'gpu_telemetry holds the settings of the simulated fleet, not measurements: the simulator produces the GPU reports. The decision history keeps the 64 most recent decisions.',
    schema: databaseTables.map(([table, holds]) => `${table}  ·  ${holds}`).join('\n'),
  },
  {
    id: 'postgres', kind: 'source', label: 'SOURCE + INITIAL LOAD', title: 'Database changes',
    summary: 'Snapshot, then each transaction.', x: 945, y: 95, components: ['postgres', 'postgres-bootstrap'],
    implementation: 'postgres · drasi.source/postgres-transactions + postgres-bootstrap · drasi.bootstrap-provider/postgres-coordinated · storage gpu-db-indexes (drasi.state-store/rocksdb)',
    detail: 'Reads one exported snapshot of the eleven published tables, then follows the replication stream from exactly that position. It emits each committed transaction complete, never row by row, and keeps its position in the instance\'s RocksDB storage.',
    input: 'The PostgreSQL snapshot and logical replication stream of gpu_demo_publication.',
    output: 'Graph changes: one node per row, labeled with its table and keyed by the table\'s key columns.',
    example: 'A new gpu_inventory row becomes a gpu_inventory node keyed by gpu_id.',
    note: 'The source manages its own replication slot and keeps its position in the instance\'s storage, so a restart continues from where it stopped.',
  },
  {
    id: 'tables', kind: 'continuous-model', label: 'STOCK MIDDLEWARE', title: 'Current table rows',
    summary: 'One commit, one change.', x: 1215, y: 95, components: ['tables'],
    implementation: 'tables · drasi.continuous-model/stateful-middleware (no middleware configured) · storage gpu-db-indexes (drasi.state-store/rocksdb)',
    detail: 'Keeps the current rows of every published table together with the source position, and republishes each committed transaction whole. Every query and continuous model that reads the database subscribes here, so each of them sees one commit as one change and starts from the same stored rows.',
    input: 'Complete transactions from the postgres source, through a pipe of capacity one.',
    output: 'The same graph changes, one batch per commit, to every subscriber.',
    example: 'Saving a plan changes fleet_state, gpu_plan_assignments, placement_decisions and fleet_events together; no subscriber sees the new plan_version without the new assignments.',
    note: 'There is no custom configuration model: the tables are the configuration, and Continuous Queries join them directly.',
  },
  {
    id: 'policy', kind: 'continuous-model', label: 'QUERY + STOCK POLICY', title: 'Policy evaluator',
    summary: 'One decision per workload/cluster.', x: 1215, y: 535, components: ['placement-pairs', 'policy'],
    implementation: 'placement-pairs · drasi.continuous-model/query → policy · drasi.continuous-model/policy · Regorus',
    detail: 'The placement-pairs query returns one row per workload and regional cluster with everything the rules read: the workload\'s purpose, its data profile and that profile\'s policy. The Continuous Policy evaluates eligibility.rego once per row; customer, classification, purpose and region must all pass (placement.rego).',
    input: 'PlacementPair rows: workload, data profile, policy and cluster facts per pair.',
    output: 'PlacementEligibility nodes: the pair\'s facts with authorization, reasons, status, error and policy_hash.',
    example: 'Healthy eastus capacity cannot host a workload whose customer policy allows only the configured EU regions.',
    note: 'A fictional customer agreement, not a general GDPR rule. Missing or invalid context decides "unknown", which is never treated as allowed; an evaluation error stays visible per pair.',
    queryIds: ['placement-pairs'],
    schema: 'PlacementEligibility (selected properties) {\n  id: "<workload_id>/<cluster_id>"\n  authorization: "allow" | "deny" | "unknown"\n  reasons: string[]\n  status: "decided" | …; error: string | null\n  input_fingerprint: string  // the pair\'s context_key\n  policy_hash: string\n}',
  },
  {
    id: 'simulator', kind: 'continuous-model', label: 'THE LAB\'S OWN PLUGIN', title: 'Telemetry simulator',
    summary: 'Simulated execution + telemetry.', x: 1215, y: 335, components: ['simulator'],
    implementation: 'simulator · gpu-lab.continuous-model/telemetry-simulator · the only component of this graph that is not a stock Drasi plugin',
    detail: 'Stands in for the GPU fleet. It applies the saved plan it reads from the tables, lets a replica run only where the current policy decision allows it, and reports each GPU\'s load on that GPU\'s interval, including background load, power state and paused reporting.',
    input: 'The configuration and the saved plan from tables; PlacementEligibility decisions from policy.',
    output: 'GpuSample (one report per GPU), PolicyEnforcement (one execution per replica), AppliedPlan (how far the saved plan is applied) and its own fleet_events.',
    example: 'After plan v4 is saved, the simulator applies it, reports applied_plan_version 4 and raises an "applied" event; a replica whose region is no longer allowed is stopped.',
    note: 'An applied plan is not yet a confirmed one: confirmation also needs a fresh report from every GPU involved. A GPU without a report in the last five seconds counts as unreachable.',
  },
  {
    id: 'planning', kind: 'query', label: '5 CONTINUOUS QUERIES', title: 'Planning inputs',
    summary: 'Capacity, candidates, evidence.', x: 945, y: 335, components: planningQueries,
    implementation: `${planningQueries.join(' · ')} · drasi.continuous-model/query`,
    detail: 'placement-gpus gives each GPU\'s capacity for planning from its latest report; placement-candidates lists which GPU may technically host which workload. capacity-evidence and policy-evidence collect the capacities and the policy decisions into one list each, and placement-context joins them to the database\'s config_revision and plan_version: what a solve is stamped with.',
    input: 'Inventory, workloads and fleet_state from tables; GpuSample from simulator; PlacementEligibility from policy.',
    output: 'PlacementGpu, PlacementCandidate and one PlacementContext row.',
    example: 'A GPU that stops reporting loses its planning capacity five seconds after its last report, without any new input arriving.',
    note: 'The query is re-evaluated when the five seconds pass (drasi.trueNowOrLater), so staleness needs no timer outside the graph.',
    queryIds: planningQueries,
    schema: capacityQuery,
  },
  {
    id: 'optimization', kind: 'continuous-model', label: 'STOCK OPTIMIZATION × 2', title: 'Placement optimizer',
    summary: 'Placement + what-if losses.', x: 675, y: 335, components: ['solver', 'capacity-check'],
    implementation: 'solver, capacity-check · drasi.continuous-model/optimization · good_lp with the microlp mixed-integer solver',
    detail: 'solver places every replica on one eligible, policy-allowed GPU within memory and compute limits and the spread rule, moving as few replicas of the saved plan as possible, then lowering the busiest GPU\'s load. It re-solves the same model with each worker and each region removed. capacity-check is the same resource model without policy.',
    input: 'Workloads and the saved plan from tables; allowed pairs from policy; capacities, candidates and the context row from the planning queries.',
    output: 'PlacementStatus, which lists the whole solution, PlacementAssignment per replica and PlacementScenario from solver; CapacityStatus from capacity-check.',
    example: 'When no complete plan satisfies the policy, capacity-check shows whether capacity alone would have been enough.',
    note: 'The solver copies the context row it solved from onto its status (provenance), so a result can always be checked against the state it was solved for. A time limit is reported as "limit", not as infeasible.',
    schema: 'PlacementStatus {\n  status: "optimal" | "infeasible" | "unbounded" | "limit" | "error"\n  detail: string\n  signature: string  // of every input the model read\n  provenance: { fleet_id, config_revision, plan_version, capacities, policy }\n  solution: { workload_id, replica_index, gpu_id }[]  // empty unless optimal\n}',
  },
  {
    id: 'proposal', kind: 'query', label: '1 CONTINUOUS QUERY', title: 'Plan proposal',
    summary: 'The latest answer as one row.', x: 405, y: 335, components: ['placement-proposal'],
    implementation: 'placement-proposal · drasi.continuous-model/query',
    detail: 'Restates the solver\'s status row as the proposal: its status, the stamps and evidence it solved from, and the complete list of assignments, which the status row carries as its solution. An answer solved without the fleet\'s stamps is not a proposal. The row says what the solver found; it does not say that anything was saved.',
    input: 'PlacementStatus from solver.',
    output: 'One PlacementProposal row, replaced whenever the solver answers again.',
    example: 'An infeasible solve yields a proposal with status "infeasible" and no assignments.',
    note: 'A proposed plan is not a saved plan. The dashboard uses this row only to tell whether the current inputs have been solved.',
    queryIds: ['placement-proposal'],
    schema: proposalQuery,
  },
  {
    id: 'proposals', kind: 'reaction', label: 'STOCK HTTP REACTION', title: 'Proposal delivery',
    summary: 'Post each proposal to control.', x: 135, y: 335, components: ['plan-proposals'],
    implementation: 'plan-proposals · drasi.reaction/http',
    detail: 'Posts the proposal row as JSON to the control service each time it is added or updated. It has no logic of its own: the control service decides whether a proposal becomes the saved plan.',
    input: 'The PlacementProposal row from placement-proposal.',
    output: 'POST ${env:PLAN_ENDPOINT} with an internal bearer token.',
    example: 'The same proposal delivered twice records one decision: the control service recognises its latest decision.',
    note: 'A delivery that fails for a passing reason is retried by the graph. One the control service refuses for good is skipped, because a later solve replaces it.',
  },
  {
    id: 'support', kind: 'query', label: '5 CONTINUOUS QUERIES', title: 'Saved plan and lists',
    summary: 'Lists the dashboard rows embed.', x: 1215, y: 730, components: supportQueries,
    implementation: `${supportQueries.join(' · ')} · drasi.continuous-model/query`,
    detail: 'Each of these collects rows of one table into a single list, so a dashboard query can embed it: the saved plan\'s assignments, each decision\'s moves, the number of replicas the configuration asks for, the policy rules and the data profiles.',
    input: 'gpu_plan_assignments, placement_decision_moves, workload_requirements, placement_policies and data_profiles from tables.',
    output: 'PlanView, DecisionMoves, FleetDemand, PolicyRules and DataProfiles rows.',
    example: 'Deleting the last policy leaves an empty rules list, not a missing row.',
    note: 'An aggregating query groups by a node or a constant, never by a value that changes, so a group that loses its rows keeps an empty result.',
    queryIds: supportQueries,
  },
  {
    id: 'views', kind: 'query', label: '9 CONTINUOUS QUERIES', title: 'Dashboard queries',
    summary: 'Join saved state with evidence.', x: 945, y: 730, components: queryIds,
    implementation: 'ui-* · drasi.continuous-model/query',
    detail: 'Each query returns the rows of one part of the dashboard. They join what the database says (configuration, saved plan, decisions, events) with what the graph observed (reports, executions, policy decisions, solver results), and stamp rows with config_revision so the page can tell which rows belong together.',
    input: 'tables, simulator, policy, solver, capacity-check, placement-proposal and the five list queries.',
    output: 'Rows for the gpu-demo-ui reaction, one query per dashboard feed.',
    example: 'ui-placements reports "confirmed" only when every saved assignment is running, allowed by the current policy decision and covered by a fresh report of the applied plan version.',
    note: 'ui-status is the row the others are compared with: it carries the database\'s config_revision and plan_version, and the solver\'s signature only when that solve is for exactly those two.',
    queryIds,
    schema: statusQuery,
  },
  {
    id: 'delivery', kind: 'reaction', label: 'STOCK SSE REACTION', title: 'Dashboard updates',
    summary: 'Snapshots and live changes.', x: 675, y: 730, components: ['gpu-demo-ui'],
    implementation: 'gpu-demo-ui · drasi.reaction/sse',
    detail: 'Serves each dashboard query\'s current rows as a snapshot and streams every later change as a server-sent event, named by the query it came from. The port is reachable only inside the demo network; the control service proxies it to the browser.',
    input: 'The nine ui-* queries.',
    output: 'GET /snapshot/{query} and the event stream at /events.',
    example: 'A new GPU report changes one ui-gpus row; the browser receives that one row as an update event.',
    note: 'Delivery is volatile: a browser receives only what is broadcast while it is connected, so it starts from a snapshot. A quiet stream is not evidence of a healthy fleet: freshness comes from the report times in the rows.',
  },
];

export const architectureEdges: ArchitectureEdge[] = [
  {
    id: 'commands', kind: 'transport', sources: ['browser'], targets: ['control'], connections: [], path: 'M243 80 H297',
    title: 'Dashboard → control service: commands',
    implementation: 'HTTP · JSON · CSRF token · Idempotency-Key on create · expected revision on edit and remove',
    detail: 'Every edit is a command: create, edit or remove a workload, VM, GPU or policy; change simulated load, power or reporting; load a starting scenario. The control service validates it and answers only after the transaction is committed.',
    schema: 'POST /api/workloads\nIdempotency-Key: <uuid>\n{ name, replicas, … }\n\nPATCH /api/workloads/{id}\n{ expected_revision, changes: { replicas, purpose, … } }\n\nDELETE /api/workloads/{id}\nIf-Match: "<revision>"',
    changes: 'A person submits a form, moves a control or loads a scenario.',
    note: 'A command changes configuration only. No command sets a placement: the plan follows from the configuration.',
  },
  {
    id: 'updates', kind: 'transport', sources: ['control'], targets: ['browser'], connections: [], path: 'M297 110 H243',
    title: 'Control service → dashboard: proxied reads',
    implementation: 'HTTP · server-sent events · same origin',
    detail: 'The control service passes the dashboard\'s read routes through unchanged: each query\'s snapshot, the event stream, and the runtime\'s component listing that System status shows.',
    schema: `GET /snapshot/{query}   → the query's current rows\nGET /events/gpu-demo    → text/event-stream of row changes\nGET ${runtimePath}\n  → { success, data: { running, converged, components: [{ name, role, status, errorMessage? }] } }`,
    changes: 'A dashboard query\'s result changes, or the page asks for the component listing (every few seconds while visible).',
    note: 'Only these read routes are exposed; the rest of the Drasi management API is not reachable from the browser.',
  },
  {
    id: 'writes', kind: 'transport', sources: ['control'], targets: ['database'], connections: [], path: 'M513 95 H567',
    title: 'Control service → PostgreSQL',
    implementation: 'SQL transactions · sqlx',
    detail: 'Configuration commands, scenario loads and plan decisions are each one transaction. Saving a plan writes the assignments, the new plan_version, the decision with its moves and a timeline event together.',
    schema: 'BEGIN;\n  -- only if the proposal is for the current config_revision and plan_version\n  DELETE FROM / INSERT INTO gpu_plan_assignments …;\n  UPDATE fleet_state SET plan_version = …, plan_decision_id = …, plan_config_revision = …;\n  INSERT INTO placement_decisions …; INSERT INTO placement_decision_moves …;\n  INSERT INTO fleet_events …;\nCOMMIT;',
    changes: 'A command is accepted, or a proposal calls for a decision to be recorded.',
    note: 'The control service is the only writer. A proposal solved against an older configuration or plan changes nothing.',
  },
  {
    id: 'replication', kind: 'transport', sources: ['database'], targets: ['postgres'], connections: [], path: 'M783 95 H837',
    title: 'PostgreSQL → database changes source',
    implementation: 'Exported snapshot · logical replication · publication gpu_demo_publication',
    detail: 'The source first reads all eleven published tables in one snapshot, then receives every later transaction from the replication slot, starting exactly where the snapshot ended.',
    schema: databaseTables.map(([table]) => table).join('\n'),
    changes: 'Any transaction that changes a published table commits.',
    note: 'The source reads as gpu_reader and cannot write. Command receipts are not published.',
  },
  {
    id: 'transactions', kind: 'graph', sources: ['postgres'], targets: ['tables'], connections: [['postgres', 'tables']], path: 'M1053 95 H1107',
    title: 'Database changes → current table rows',
    implementation: 'postgres → tables · pipe capacity 1',
    detail: 'Each committed transaction travels as one batch of row changes. The middleware stores the rows with the source position before it publishes them, so the two never disagree after a restart.',
    schema: 'gpu_inventory { gpu_id, name, host_id, cluster_id, model, memory_mib, scheduling_enabled, revision, … }\nfleet_state { fleet_id, scenario, config_revision, plan_version, plan_decision_id, … }',
    changes: 'A transaction commits in PostgreSQL.',
    note: graphNote,
  },
  {
    id: 'rows', kind: 'graph', sources: ['tables'], targets: ['planning', 'optimization', 'simulator', 'policy', 'support', 'views'],
    connections: [...reading('tables', ['placement-pairs', 'simulator', 'placement-gpus', 'placement-candidates', 'placement-context',
      'solver', 'capacity-check', ...supportQueries]), ...reading('tables', queryIds.filter(id => id !== 'ui-policy'))],
    path: 'M1150 143 V215 H945 V287',
    branches: ['M945 215 H675 V287', 'M1215 143 V287', 'M1323 95 H1342 V535 H1323', 'M1342 535 V730 H1323', 'M1342 730 V800 H945 V778'],
    title: 'Current table rows → everything that reads the database',
    implementation: 'tables → queries, policy pairs, simulator, solver and capacity-check',
    detail: 'Configuration, the saved plan, decisions and events reach the rest of the graph from this one place. Each subscriber receives a commit as one change, so none of them can see half of a transaction.',
    schema: 'workload_requirements { workload_id, name, replicas, memory_mib_per_replica, compute_units_per_replica, data_profile_id, purpose, revision, … }\ngpu_plan_assignments { workload_id, replica_index, gpu_id, … }\nfleet_state { config_revision, plan_version, … }',
    changes: 'A command, a scenario load or a plan decision commits.',
    note: `${graphNote} Only ui-policy among the dashboard queries does not read the tables.`,
  },
  {
    id: 'decisions', kind: 'graph', sources: ['policy'], targets: ['simulator', 'planning', 'optimization'],
    connections: [['policy', 'simulator'], ['policy', 'policy-evidence'], ['policy', 'solver']],
    path: 'M1215 487 V383', branches: ['M1150 487 V435 H980 V383', 'M980 435 H710 V383'],
    title: 'Policy decisions → simulator, planning evidence and solver',
    implementation: 'policy → simulator, policy-evidence, solver',
    detail: 'The same decisions limit where the solver may place a replica, decide whether the simulator lets a running replica continue, and are recorded as evidence with each solve.',
    schema: 'PlacementEligibility {\n  workload_id, cluster_id, region\n  authorization: "allow" | "deny" | "unknown"\n  reasons: string[]; status; error; policy_hash\n}',
    changes: 'A workload, data profile, policy or cluster changes, so a pair is evaluated again.',
    note: `${graphNote} The solver uses only pairs that are decided and allowed.`,
  },
  {
    id: 'reports', kind: 'graph', sources: ['simulator'], targets: ['planning'], connections: [['simulator', 'placement-gpus']], path: 'M1107 335 H1053',
    title: 'Simulator → planning capacity',
    implementation: 'simulator → placement-gpus',
    detail: 'Each GPU\'s latest report tells the capacity query how much memory and compute the background load leaves for managed replicas.',
    schema: 'GpuSample (selected properties) {\n  gpu_id: UUID\n  report_sequence: decimal string\n  report_time_ms: integer\n  applied_plan_version: decimal string | null\n  background_memory_requested_mib: integer\n  background_compute_units: integer\n  managed_memory_mib: integer\n  managed_compute_units: integer\n  busy_percent: integer\n}',
    changes: 'A GPU reports on its interval, or stops reporting.',
    note: graphNote,
  },
  {
    id: 'model-inputs', kind: 'rows', sources: ['planning'], targets: ['optimization'],
    connections: [...reading('placement-gpus', ['solver', 'capacity-check']), ...reading('placement-candidates', ['solver', 'capacity-check']),
      ['placement-context', 'solver']],
    path: 'M837 335 H783',
    title: 'Planning inputs → optimizer',
    implementation: 'placement-gpus, placement-candidates → solver, capacity-check · placement-context → solver',
    detail: 'The optimization models are built from query rows: the GPUs with capacity, the workload/GPU candidates, and the one context row whose stamps and evidence the solver copies onto its result.',
    schema: 'PlacementGpu { gpu_id, host_id, cluster_id, region, installed_memory_mib, memory_mib, compute_units, eligible }\nPlacementCandidate { workload_id, gpu_id, cluster_id, host_id, region, failure_domain, replicas, spread, memory_mib, compute_units }\nPlacementContext { id, fleet_id, config_revision, plan_version, capacities, policy }',
    changes: 'Capacity, candidates, policy evidence or the database\'s counters change; the solver waits briefly for changes to settle before it solves.',
    note: rowNote,
  },
  {
    id: 'solution', kind: 'graph', sources: ['optimization'], targets: ['proposal'], connections: [['solver', 'placement-proposal']], path: 'M567 335 H513',
    title: 'Solver → plan proposal',
    implementation: 'solver → placement-proposal',
    detail: 'The solver publishes one status row per result, with the stamps it solved from and the whole solution: one assignment per replica when it found a plan, none otherwise. The proposal query reads only that row, so a proposal never mixes two results.',
    schema: 'PlacementStatus {\n  status, detail, signature, provenance\n  solution: { workload_id, replica_index, gpu_id }[]\n}',
    changes: 'The solver finishes a solve.',
    note: graphNote,
  },
  {
    id: 'proposal-rows', kind: 'rows', sources: ['proposal'], targets: ['proposals'], connections: [['placement-proposal', 'plan-proposals']], path: 'M297 335 H243',
    title: 'Plan proposal → proposal delivery',
    implementation: 'placement-proposal → plan-proposals',
    detail: 'The reaction receives the proposal row each time it is added or updated and renders it as the JSON body of one request.',
    schema: 'PlacementProposal {\n  fleet_id, status, detail, scheduling_signature\n  config_revision, plan_version\n  capacities, policy\n  assignments: { workload_id, replica_index, gpu_id }[]\n}',
    changes: 'The solver answers again, so the proposal row is replaced.',
    note: rowNote,
  },
  {
    id: 'proposal-post', kind: 'transport', sources: ['proposals'], targets: ['control'], connections: [], path: 'M170 287 V215 H370 V143',
    title: 'Proposal delivery → control service',
    implementation: 'HTTP POST /internal/placement-proposals · bearer token',
    detail: 'The control service compares the proposal\'s config_revision and plan_version with fleet_state. If they match, it saves a changed plan as the next version, or records that no complete plan fits or that the result is unknown; a solution that names a workload or GPU the database does not have waits for the next proposal, and nothing is recorded. Otherwise the proposal is superseded.',
    schema: 'POST /internal/placement-proposals\n{ status, detail, scheduling_signature, config_revision, plan_version, assignments, capacities, policy }\n\n→ { outcome, decision_id, plan_version }',
    changes: 'The proposal row is added or updated.',
    note: 'Accepting the request is not saving a plan. What was decided appears in the database, and from there in the dashboard\'s decisions and timeline.',
  },
  {
    id: 'evidence', kind: 'graph', sources: ['policy', 'simulator', 'optimization'], targets: ['views'],
    connections: [...reading('simulator', ['ui-gpus', 'ui-clusters', 'ui-workloads', 'ui-placements', 'ui-status', 'ui-timeline']),
      ...reading('policy', ['ui-workloads', 'ui-placements', 'ui-policy']), ['solver', 'ui-resilience'], ['capacity-check', 'ui-resilience']],
    path: 'M1180 583 V605 H980 V682', feeders: ['M1107 360 H1080 V605', 'M675 383 V605 H980'],
    title: 'Policy, simulator and optimizer → dashboard queries',
    implementation: 'simulator, policy, solver, capacity-check → ui-* queries',
    detail: 'The dashboard queries read what the graph observed directly from the components that produced it: reports, executions and events from the simulator, decisions from the policy, and loss scenarios and the capacity comparison from the two optimization models.',
    schema: 'GpuSample, PolicyEnforcement, AppliedPlan, fleet_events   // simulator\nPlacementEligibility                                      // policy\nPlacementStatus, PlacementScenario                        // solver\nCapacityStatus                                            // capacity-check',
    changes: 'A GPU reports, a replica starts or stops, a pair is decided or a solve finishes.',
    note: `${graphNote} The simulator's events and the control service's share one label, fleet_events, so the timeline is one query.`,
  },
  {
    id: 'proposal-views', kind: 'rows', sources: ['proposal'], targets: ['views'],
    connections: reading('placement-proposal', ['ui-workloads', 'ui-placements', 'ui-status']), path: 'M405 383 V630 H910 V682',
    title: 'Plan proposal → dashboard queries',
    implementation: 'placement-proposal → ui-workloads, ui-placements, ui-status',
    detail: 'The dashboard queries compare the proposal\'s stamps with fleet_state to tell whether the current configuration and plan have been solved. Until they have, counts are unknown and the status row carries no signature.',
    schema: 'PlacementProposal { config_revision, plan_version, scheduling_signature, … }',
    changes: 'The solver answers again.',
    note: rowNote,
  },
  {
    id: 'lists', kind: 'rows', sources: ['support'], targets: ['views'],
    connections: [...reading('plan-view', ['ui-workloads', 'ui-placements']), ['fleet-demand', 'ui-placements'],
      ['policy-rules', 'ui-status'], ['data-profiles', 'ui-status'], ['decision-moves', 'ui-decisions']],
    path: 'M1107 730 H1053',
    title: 'Saved plan and lists → dashboard queries',
    implementation: 'plan-view, fleet-demand → ui-placements (plan-view also → ui-workloads) · policy-rules, data-profiles → ui-status · decision-moves → ui-decisions',
    detail: 'A dashboard row embeds a whole list: the saved plan\'s assignments in the placement row, the rules and data profiles in the status row, the moves in each decision.',
    schema: 'PlanView { fleet_id, assignments[] }\nDecisionMoves { decision_id, moves[] }\nFleetDemand { fleet_id, required_replicas }\nPolicyRules { fleet_id, rules[] }\nDataProfiles { fleet_id, profiles[] }',
    changes: 'A plan is saved, a decision is recorded, or workloads, policies or data profiles change.',
    note: rowNote,
  },
  {
    id: 'results', kind: 'rows', sources: ['views'], targets: ['delivery'], connections: queryIds.map(id => [id, 'gpu-demo-ui'] as const), path: 'M837 730 H783',
    title: 'Dashboard queries → dashboard updates',
    implementation: 'ui-* → gpu-demo-ui',
    detail: 'The reaction subscribes to all nine queries. It keeps each query\'s current rows for snapshots and forwards every added, updated or deleted row as an event.',
    schema: 'ui-status {\n  fleet_id, config_revision, plan_version, scenario\n  inputs_ready, scheduling_signature\n  policy_rules[], data_profiles[], policy_rules_current\n}',
    changes: 'Any dashboard query\'s result changes.',
    note: rowNote,
  },
  {
    id: 'stream', kind: 'transport', sources: ['delivery'], targets: ['control'], connections: [], path: 'M567 730 H15 V180 H330 V143',
    title: 'Dashboard updates → control service',
    implementation: 'HTTP snapshots · server-sent events · inside the demo network',
    detail: 'The control service fetches snapshots and relays the event stream from the reaction\'s port, and passes both to the browser under its own origin.',
    schema: 'GET /snapshot/{query} → the query\'s current rows\nGET /events → event stream; each event names its query',
    changes: 'A browser connects, or a dashboard query\'s result changes.',
    note: 'A browser that connects takes each query\'s snapshot first and then applies the events that follow it.',
  },
];
