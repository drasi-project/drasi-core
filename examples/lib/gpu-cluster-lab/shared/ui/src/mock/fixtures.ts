import type { ResultRow } from '@drasi/react/client';
import { replicaReady } from '../Evidence';
import { nullableNumber, nullableText, number, records, text, validateRow, type QueryId } from '../rows';

export type MockRows = Record<QueryId, ResultRow[]>;
export const snapshotTime = Date.UTC(2026, 8, 27, 12, 0);
// What the fleet rows of a starting scenario were derived from: the configuration revision and the optimizer's solve.
export const stamps = { config_revision: '1', scheduling_signature: 'mock-solve-initial' };
export const policyHash = 'mock-policy-hash-initial';
// The two components that record timeline events, and the only kinds each records: the control service
// in PostgreSQL, the simulator in the graph.
const eventKinds: Record<'control' | 'simulator', readonly string[]> = {
  control: ['scenario-loaded', 'committed', 'infeasible', 'solver-unknown'],
  simulator: ['component-status', 'execution-running', 'replica-moved', 'suspended', 'fenced', 'applied'],
};
export const profiles: Record<string, { name: string; memory: number; demand: number }> = {
  'assistant-v1': { name: 'Qwen2.5-32B assistant', memory: 76 * 1024, demand: 55 },
  'chat-v1': { name: 'Llama3.1-8B chat', memory: 24 * 1024, demand: 30 },
  'embeddings-v1': { name: 'BGE embeddings', memory: 4 * 1024, demand: 20 },
  'reranker-v1': { name: 'BGE reranker', memory: 4 * 1024, demand: 25 },
};

export function workload(id: string, name: string, profileId: string, replicas: number, regional: boolean): ResultRow {
  const profile = profiles[profileId];
  if (!profile) throw new Error(`Unknown mock profile: ${profileId}`);
  return {
    workload_id: id, name, profile_id: profileId, replicas, running_replicas: 0, ready_replicas: 0,
    suspended_replicas: 0, fenced_replicas: 0,
    memory_mib_per_replica: profile.memory, compute_units_per_replica: profile.demand,
    data_profile_id: regional ? 'customer-eu-documents' : 'demo-open',
    purpose: regional ? 'customer-support' : 'demo', spread_across_domains: true, revision: '1',
  };
}

export function gpu(host: string, cluster: string, slot: number, region = 'westeurope'): ResultRow {
  return {
    gpu_id: `mock-${host}-${slot}`, name: `${host} / GPU ${slot}`, host_id: host, cluster_id: cluster, slot, region,
    memory_mib: 81920, inventory_revision: '1', telemetry_revision: '1', health: 'healthy',
    powered_on: true, reporting_enabled: true, scheduling_enabled: true,
    background_compute_units: 10, background_memory_mib: 0, interval_ms: 1000,
    modeled_memory_used_mib: 0, total_compute_units: 10, busy_percent: 10,
    managed_memory_mib: 0, managed_compute_units: 0, reported_background_compute_units: 10, background_memory_allocated_mib: 0,
    sample_age_ms: 200, sample_plan_version: '1', report_sequence: '18',
    report_time_ms: snapshotTime - 200, sample_inventory_revision: '1', sample_telemetry_revision: '1',
    reported_background_memory_requested_mib: 0,
  };
}

export function fixture(name: string): MockRows {
  if (!['baseline', 'fragmentation', 'regional-boundary'].includes(name)) throw new Error(`Unknown preview scenario: ${name}`);
  const regional = name === 'regional-boundary';
  const fragmented = name === 'fragmentation';
  const topology = [
    { id: 'eu-primary', name: 'EU Primary', region: 'westeurope', hosts: ['inference-a', 'inference-b', 'inference-c'] },
    ...(regional ? [
      { id: 'eu-recovery', name: 'EU Recovery', region: 'northeurope', hosts: ['recovery-a', 'recovery-b'] },
      { id: 'us-spare', name: 'US Spare', region: 'eastus', hosts: ['us-a', 'us-b'] },
    ] : []),
  ];
  const gpus = topology.flatMap(c => c.hosts.flatMap(h => [gpu(h, c.id, 0, c.region), gpu(h, c.id, 1, c.region)]));
  const specs = fragmented
    ? [['chat-alpha', 'chat-v1'], ['chat-bravo', 'chat-v1'], ['chat-charlie', 'chat-v1']]
    : [['assistant', 'assistant-v1'], ['chat', 'chat-v1'], ['embeddings', 'embeddings-v1'], ['reranker', 'reranker-v1']];
  const workloads = specs.map(([id, profile]) => workload(`mock-${id}`, id, profile, 2, regional));
  const layout: [string, number, string, number][] = fragmented ? [
    ['chat-alpha', 0, 'inference-a', 0], ['chat-bravo', 0, 'inference-a', 1],
    ['chat-alpha', 1, 'inference-b', 0], ['chat-charlie', 0, 'inference-b', 1],
    ['chat-bravo', 1, 'inference-c', 0], ['chat-charlie', 1, 'inference-c', 1],
  ] : [
    ['assistant', 0, 'inference-a', 0], ['chat', 0, 'inference-a', 1],
    ['assistant', 1, 'inference-b', 0], ['embeddings', 0, 'inference-b', 1],
    ['reranker', 0, 'inference-b', 1], ['chat', 1, 'inference-c', 0],
    ['reranker', 1, 'inference-c', 0], ['embeddings', 1, 'inference-c', 1],
  ];
  const assignments = layout.map(([name, replica, host, slot]) => {
    const w = workloads.find(w => w.workload_id === `mock-${name}`);
    const g = gpus.find(g => g.gpu_id === `mock-${host}-${slot}`);
    if (!w || !g) throw new Error('Invalid mock layout');
    g.modeled_memory_used_mib = number(g, 'modeled_memory_used_mib') + number(w, 'memory_mib_per_replica');
    g.total_compute_units = number(g, 'total_compute_units') + number(w, 'compute_units_per_replica');
    g.busy_percent = Math.min(100, number(g, 'total_compute_units'));
    w.running_replicas = number(w, 'running_replicas') + 1;
    w.ready_replicas = number(w, 'ready_replicas') + 1;
    return allocation(w, replica, text(g, 'gpu_id'));
  });
  const policyId = regional ? 'customer-eu-processing' : 'demo-permissive';
  const rows: MockRows = {
    'ui-gpus': gpus,
    'ui-workloads': workloads,
    'ui-clusters': topology.map(c => ({ cluster_id: c.id, name: c.name, region: c.region, registered_workers: c.hosts.length, healthy_gpus: c.hosts.length * 2 })),
    'ui-placements': [{
      fleet_id: 'demo', ...stamps, status: 'unknown', reason: '',
      desired: assignments, actual: [], desired_plan_version: '1', applied_plan_version: null,
      confirmed_plan_version: null, decision_id: 'mock-initial-layout',
    }],
    'ui-resilience': [{
      fleet_id: 'demo', ...stamps, status: 'current', placement_status: 'optimal',
      workers: topology.flatMap(c => c.hosts.map(excluded => ({ excluded, feasible: true, detail: 'All required replicas can run again in allowed regions after this VM fails.' }))),
      regions: topology.map(c => ({ excluded: c.region, feasible: regional,
        detail: regional ? 'A permitted region has enough capacity for all required replicas.' : 'Loss of the only region leaves no capacity.' })),
      capacity_only_feasible: null, capacity_only_detail: '',
    }],
    'ui-decisions': [{
      // A scenario's own plan was not solved, so its decision names no solve and has no movement or memory facts.
      decision_id: 'mock-initial-layout', sequence: '1', config_revision: stamps.config_revision, scheduling_signature: '',
      outcome: 'feasible', stage: 'committed', plan_version: '1', reason_codes: ['fixture-setup'], moves: [],
      summary: `Plan v1 was loaded with the ${name} scenario.`,
      moved_replicas: null, new_replicas: null, retained_replicas: null,
      pre_plan_free_memory_mib: null, pre_plan_largest_gap_mib: null,
    }],
    'ui-status': [{
      fleet_id: 'demo', ...stamps, plan_version: '1', scenario: name, inputs_ready: true,
      policy_rules_current: true,
      policy_rules: [true, false].map(eu => {
        const id = eu ? 'customer-eu-processing' : 'demo-permissive';
        return { policy_id: id, name: id, customer_id: eu ? 'customer-eu' : 'demo', revision: '1',
          allowed_regions: eu ? ['northeurope', 'westeurope'] : ['*'],
          allowed_purposes: [eu ? 'customer-support' : 'demo'],
          allowed_classifications: [eu ? 'restricted' : 'synthetic'],
          authority_ref: eu ? 'customer-eu-contract-v1' : 'demo-fixture' };
      }),
      data_profiles: [true, false].map(eu => ({
        data_profile_id: eu ? 'customer-eu-documents' : 'demo-open', customer_id: eu ? 'customer-eu' : 'demo',
        classification: eu ? 'restricted' : 'synthetic', policy_id: eu ? 'customer-eu-processing' : 'demo-permissive',
        revision: '1', authority_ref: eu ? 'customer-eu-contract-v1' : 'demo-fixture' })),
    }],
    'ui-timeline': [],
    'ui-policy': workloads.flatMap(w => topology.map(c => ({
      id: `${w.workload_id}/${c.id}`, workload_id: w.workload_id, purpose: w.purpose,
      policy_id: policyId, policy_revision: '1', cluster_id: c.id, region: c.region,
      authorization: regional && c.region === 'eastus' ? 'deny' : 'allow', current: true,
      reasons: regional && c.region === 'eastus' ? ['region-not-permitted'] : [],
      error: null, authority_ref: regional ? 'customer-eu-contract-v1' : 'demo-fixture',
      allowed_regions: regional ? ['westeurope', 'northeurope'] : ['*'],
      input_fingerprint: `mock-input-${w.workload_id}-${c.id}`, policy_hash: policyHash,
      data_profile_id: w.data_profile_id,
    }))),
  };
  // The control service records the scenario's plan; the simulator applies it a moment later, and the GPUs report after that.
  raise(rows, 'scenario-loaded', text(rows['ui-decisions'][0], 'summary'), 'mock-initial-layout', '1', snapshotTime);
  applyPlan(rows);
  bindFixtureAuthorizations(rows);
  measure(rows);
  settle(rows);
  for (const query of Object.keys(rows) as QueryId[]) rows[query] = rows[query].map(row => validateRow(query, row));
  return rows;
}

// A preview edit is a configuration change that nothing has evaluated: the status row moves to a new revision
// with no current solve, and the placement and recovery rows stay behind, derived from the earlier revision.
// The graph records no event for a configuration change, so the timeline stays as it is.
export function invalidateEvidence(rows: MockRows): void {
  const status = rows['ui-status'][0];
  Object.assign(status, { policy_rules_current: false, scheduling_signature: '',
    config_revision: String(BigInt(text(status, 'config_revision')) + 1n) });
  for (const g of rows['ui-gpus']) {
    for (const key of ['modeled_memory_used_mib', 'total_compute_units', 'busy_percent', 'sample_age_ms', 'sample_plan_version',
      'report_sequence', 'report_time_ms', 'sample_inventory_revision', 'sample_telemetry_revision', 'reported_background_memory_requested_mib',
      'managed_memory_mib', 'managed_compute_units', 'reported_background_compute_units', 'background_memory_allocated_mib']) g[key] = null;
    g.health = 'unknown';
  }
  Object.assign(rows['ui-placements'][0], { actual: [], applied_plan_version: null });
  Object.assign(rows['ui-resilience'][0], { status: 'checking', placement_status: null, workers: [], regions: [] });
  rows['ui-policy'] = rows['ui-workloads'].flatMap(w => rows['ui-clusters'].map(c => {
    const old = rows['ui-policy'].find(p => p.workload_id === w.workload_id && p.cluster_id === c.cluster_id && p.data_profile_id === w.data_profile_id)
      ?? rows['ui-policy'].find(p => p.data_profile_id === w.data_profile_id);
    return { ...old, id: `${w.workload_id}/${c.cluster_id}`, workload_id: w.workload_id, cluster_id: c.cluster_id,
      region: c.region, data_profile_id: w.data_profile_id, purpose: w.purpose, policy_id: old?.policy_id ?? 'unresolved',
      policy_revision: old?.policy_revision ?? null, authority_ref: old?.authority_ref ?? 'unresolved',
      allowed_regions: old?.allowed_regions ?? [], policy_hash: 'mock-policy-hash-unevaluated',
      input_fingerprint: 'mock-input-unevaluated', authorization: 'unknown', current: false,
      reasons: [], error: 'No policy evaluator is connected.' };
  }));
  settle(rows);
  // Nothing observes the edited fleet, so its counts are unknown rather than zero.
  for (const w of rows['ui-workloads']) for (const key of ['running_replicas', 'ready_replicas', 'suspended_replicas', 'fenced_replicas']) w[key] = null;
  for (const c of rows['ui-clusters']) c.healthy_gpus = null;
}

export function allocation(w: ResultRow, index: number, gpuId: string): ResultRow {
  return { id: `${w.workload_id}/${index}`, workload_id: w.workload_id, replica_index: index, gpu_id: gpuId,
    profile_id: w.profile_id, data_profile_id: w.data_profile_id, purpose: w.purpose,
    memory_mib: w.memory_mib_per_replica, compute_units: w.compute_units_per_replica };
}
// What the simulator publishes for a plan it has just applied: every replica running, acknowledged at that moment.
function executions(assignments: ResultRow[], at: number): ResultRow[] {
  return assignments.map(a => ({ ...a, state: 'running', reason: 'current-plan-allowed',
    input_fingerprint: `mock-authorized-${a.id}`, acknowledged_at_ms: at }));
}
export function bindFixtureAuthorizations(rows: MockRows): void {
  rows['ui-placements'][0].actual = records(rows['ui-placements'][0], 'actual').map(a => {
    if (a.state !== 'running') return a;
    const g = findRow(rows['ui-gpus'], 'gpu_id', text(a, 'gpu_id'));
    const pair = rows['ui-policy'].find(p => p.workload_id === a.workload_id && p.cluster_id === g.cluster_id);
    if (!pair || pair.authorization !== 'allow') throw new Error('Illustrated running allocation requires an explicit allow pair');
    return { ...a, input_fingerprint: pair.input_fingerprint };
  });
}
// The time of the next thing to happen: a second after the newest event.
export function nextMoment(rows: MockRows): number {
  return Math.max(...rows['ui-timeline'].map(event => number(event, 'time_ms'))) + 1000;
}
// Records an event as its component does: one of that component's kinds, next in the component's own sequence.
// Events of one operation share a time. Returns the event's time.
export function raise(rows: MockRows, kind: string, message: string, decision: string | null, version: string | null, at = nextMoment(rows)): number {
  const component = (['control', 'simulator'] as const).find(name => eventKinds[name].includes(kind));
  if (!component) throw new Error(`No component of the graph records a ${kind} event`);
  const sequence = rows['ui-timeline'].filter(event => event.component_id === component).length + 1;
  rows['ui-timeline'].unshift({ event_id: `${component === 'control' ? 'db' : 'sim'}/${sequence}`, event_sequence: String(sequence),
    time_ms: at, component_id: component, kind, message, decision_id: decision, plan_version: version });
  return at;
}
function location(rows: MockRows, gpuId: unknown): string {
  const g = findRow(rows['ui-gpus'], 'gpu_id', String(gpuId));
  return `${text(g, 'host_id')} / GPU ${number(g, 'slot')}`;
}
// The simulator reports every replica whose execution it changed, in its own words. `before` is what it ran until then.
export function reportExecutions(rows: MockRows, before: ResultRow[], at: number): void {
  const p = rows['ui-placements'][0], version = nullableText(p, 'applied_plan_version');
  const decision = version !== null && version === p.desired_plan_version ? nullableText(p, 'decision_id') : null;
  const changed = [...records(p, 'actual')].sort((left, right) => text(left, 'id').localeCompare(text(right, 'id')));
  for (const a of changed) {
    const replica = `${text(findRow(rows['ui-workloads'], 'workload_id', text(a, 'workload_id')), 'name')} replica ${number(a, 'replica_index') + 1}`;
    const here = location(rows, a.gpu_id), origin = before.find(b => b.id === a.id);
    if (a.state === 'suspended') raise(rows, 'suspended', `${replica} paused on ${here}; memory retained.`, decision, version, at);
    else if (a.state === 'fenced') raise(rows, 'fenced', `${replica} stopped by policy on ${here}; resources released.`, decision, version, at);
    else if (origin && origin.gpu_id !== a.gpu_id) raise(rows, 'replica-moved', `${replica} moved from ${location(rows, origin.gpu_id)} to ${here}.`, decision, version, at);
    else raise(rows, 'execution-running', `${replica} is running on ${here}.`, decision, version, at);
  }
}
// The simulator applies the saved plan: it runs every replica where the plan puts it and reports that. Returns when.
export function applyPlan(rows: MockRows): number {
  const p = rows['ui-placements'][0], before = records(p, 'actual'), at = nextMoment(rows);
  p.actual = executions(records(p, 'desired'), at);
  p.applied_plan_version = p.desired_plan_version;
  reportExecutions(rows, before, at);
  return raise(rows, 'applied', 'Simulator applied the complete plan. Fresh GPU reports are still required.',
    nullableText(p, 'decision_id'), nullableText(p, 'applied_plan_version'), at);
}
// The GPUs that are on and reporting send a report of what they run. By default they report just after the newest event.
export function measure(rows: MockRows, version = '1', reportTime = nextMoment(rows) - 200): void {
  for (const g of rows['ui-gpus']) {
    if (!g.powered_on || !g.reporting_enabled) continue;
    const actual = records(rows['ui-placements'][0], 'actual').filter(a => a.gpu_id === g.gpu_id);
    g.managed_memory_mib = actual.filter(a => a.state !== 'fenced').reduce((sum, a) => sum + number(a, 'memory_mib'), 0);
    g.managed_compute_units = actual.filter(a => a.state === 'running').reduce((sum, a) => sum + number(a, 'compute_units'), 0);
    g.reported_background_compute_units = g.background_compute_units;
    g.reported_background_memory_requested_mib = g.background_memory_mib;
    g.background_memory_allocated_mib = Math.min(number(g, 'background_memory_mib'), 81920 - number(g, 'managed_memory_mib'));
    g.modeled_memory_used_mib = number(g, 'managed_memory_mib') + number(g, 'background_memory_allocated_mib');
    g.total_compute_units = number(g, 'background_compute_units') + number(g, 'managed_compute_units');
    g.busy_percent = Math.min(100, number(g, 'total_compute_units'));
    g.sample_age_ms = 200; g.sample_plan_version = version;
    g.report_time_ms = reportTime;
    g.sample_inventory_revision = g.inventory_revision; g.sample_telemetry_revision = g.telemetry_revision;
  }
}
export function summarize(rows: MockRows): void {
  const placement = rows['ui-placements'][0];
  const actual = records(placement, 'actual');
  for (const w of rows['ui-workloads']) {
    const replicas = actual.filter(a => a.workload_id === w.workload_id);
    w.running_replicas = replicas.filter(a => a.state === 'running').length;
    w.suspended_replicas = replicas.filter(a => a.state === 'suspended').length;
    w.fenced_replicas = replicas.filter(a => a.state === 'fenced').length;
    w.ready_replicas = replicas.filter(a => replicaReady(a, {
      placement, status: rows['ui-status'][0], workloads: rows['ui-workloads'],
      gpus: rows['ui-gpus'], policies: rows['ui-policy'],
    })).length;
  }
  for (const c of rows['ui-clusters']) {
    const gpus = rows['ui-gpus'].filter(g => g.cluster_id === c.cluster_id);
    c.registered_workers = new Set(gpus.map(g => g.host_id)).size;
    c.healthy_gpus = gpus.filter(g => g.health === 'healthy').length;
  }
}

// Derives what the graph derives from the other rows: the workload and cluster counts, the placement row's status
// and reason (the ui-placements query's cases and sentences) and the recovery row's capacity comparison (ui-resilience's).
export function settle(rows: MockRows): void {
  summarize(rows);
  const p = rows['ui-placements'][0], status = rows['ui-status'][0], r = rows['ui-resilience'][0];
  const saved = records(p, 'desired').length, version = text(status, 'plan_version');
  const active = records(p, 'actual').filter(a => a.state !== 'fenced').length;
  const required = rows['ui-workloads'].reduce((sum, w) => sum + number(w, 'replicas'), 0);
  const confirmed = rows['ui-workloads'].reduce((sum, w) => sum + (nullableNumber(w, 'ready_replicas') ?? 0), 0);
  // Without the simulator's view of the configuration, or a solve of the current inputs, nothing is known.
  const state = status.inputs_ready !== true || !status.scheduling_signature ? 'unknown'
    : p.applied_plan_version !== version ? 'awaiting-application'
      : confirmed === saved && active === saved && required === saved ? 'confirmed' : 'awaiting-measurements';
  Object.assign(p, { status: state, confirmed_plan_version: state === 'confirmed' ? version : null,
    reason: state === 'confirmed' ? 'Current replicas match the saved plan, policy and fresh reports.'
      : state === 'awaiting-measurements'
        ? `Waiting for fleet confirmation: ${confirmed} confirmed, ${active} active, ${saved} saved, ${required} required replicas.`
        : 'Waiting for matching runtime, application and report evidence.' });
  const infeasible = r.status === 'current' && r.placement_status === 'infeasible';
  if (!infeasible) r.capacity_only_feasible = null;
  r.capacity_only_detail = r.status !== 'current' ? 'No capacity-only result for these inputs.'
    : r.placement_status === 'optimal' ? 'The policy-constrained placement is feasible.'
      : !infeasible ? 'The solver has no placement result for these inputs.'
      : r.capacity_only_feasible === true ? 'Capacity alone could place every replica; data policy blocks the plan.'
        : 'Capacity alone cannot place every replica.';
}

export function findRow(rows: ResultRow[], field: string, id: string): ResultRow {
  const row = rows.find(r => text(r, field) === id);
  if (!row) throw new Error(`Mock ${field} not found: ${id}`);
  return row;
}
