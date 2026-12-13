import type { ResultRow } from '@drasi/react/client';
import { number, records, text, validateRow, type QueryId } from '../rows';
import { allocation, applyPlan, bindFixtureAuthorizations, findRow, fixture, gpu, measure, nextMoment, raise, reportExecutions, settle, workload, type MockRows } from './fixtures';

export const scenarios = [
  { id: 'healthy', fixture: 'baseline', title: 'Baseline · all replicas confirmed', detail: 'All eight service replicas are running and confirmed by GPU reports. The fleet could recover from one VM failure, but not the loss of its only region.' },
  { id: 'reports-paused', fixture: 'baseline', title: 'Reports paused · still within five seconds', detail: 'Processing continues and the last report is retained. It is 4.8 seconds old, so it has not yet passed the five-second deadline.' },
  { id: 'reports-expired', fixture: 'baseline', title: 'Reports paused · now overdue', detail: 'Two GPUs have not reported for more than five seconds. Eight replicas still run, but only six are confirmed by recent reports. A missing report does not prove a GPU has stopped.' },
  { id: 'power-off', fixture: 'baseline', title: 'VM powered off · loss not yet detected', detail: 'Processing on inference-a stops immediately. Its last reports are still recent, so placement decisions have not yet detected the VM failure.' },
  { id: 'worker-lost', fixture: 'baseline', title: 'VM failure · waiting for a new plan', detail: 'The five-second report deadline has passed. Six replicas are still running; a complete replacement plan is needed.' },
  { id: 'worker-recovered', fixture: 'baseline', title: 'VM failure · all replicas recovered', detail: 'All eight replicas now run on inference-b and inference-c. Another VM failure would leave too little capacity. Recovery does not mean uninterrupted service.' },
  { id: 'fragmented', fixture: 'fragmentation', title: 'Memory fragmentation · starting layout', detail: 'Six chat replicas each reserve 24 GiB, one per GPU. There is 336 GiB free overall, but only 56 GiB free on any single GPU—not enough for a 76 GiB assistant.' },
  { id: 'fragmentation-requested', fixture: 'fragmentation', title: 'Memory fragmentation · replica requested', detail: 'One assistant replica is requested. No single GPU has the 76 GiB it needs, so it has no saved allocation yet. Plan v1 remains saved until a new plan is saved.' },
  { id: 'plan-committed', fixture: 'fragmentation', title: 'Memory fragmentation · plan saved', detail: 'Plan v2 is saved to the database. Processing and GPU reports still reflect v1. Dashed tiles show planned replicas, not replicas confirmed running there.' },
  { id: 'plan-applied', fixture: 'fragmentation', title: 'Memory fragmentation · plan applied', detail: 'The simulator has applied v2, but the latest GPU reports still show v1. Applying a plan is not the same as confirming it through new reports.' },
  { id: 'plan-confirmed', fixture: 'fragmentation', title: 'Memory fragmentation · all replicas confirmed', detail: 'New GPU reports confirm v2. All seven replicas are confirmed after moving exactly one existing replica.' },
  { id: 'tenant-demand', fixture: 'baseline', title: 'More demand · no VM failure margin', detail: 'Two tenant-chat replicas raise workload demand to 320 units. Everything fits now, but one VM failure would leave only 300 units available for workloads.' },
  { id: 'tenant-restored', fixture: 'baseline', title: 'More demand · ready VM added', detail: 'Adding a fourth ready VM restores the ability to recover from one VM failure. The demo adds simulated ready capacity; it does not create a real Azure VM.' },
  { id: 'regional', fixture: 'regional-boundary', title: 'Regional policy · all replicas confirmed', detail: 'Policy allows these workloads in West Europe and North Europe, but not East US. East US GPUs still report normally; hardware availability does not override policy.' },
  { id: 'region-recovered', fixture: 'regional-boundary', title: 'West Europe failure · recovered in North Europe', detail: 'All required replicas now run on four North Europe GPUs. Another VM failure there would leave too little capacity in allowed regions.' },
  { id: 'regional-infeasible', fixture: 'regional-boundary', title: 'Another VM failure · cannot recover all replicas', detail: 'Only two allowed GPUs remain: 150 demand units for workloads needing 260. East US capacity is available but prohibited. The previous saved plan is retained; only surviving, allowed replicas run.' },
  { id: 'regional-restored', fixture: 'regional-boundary', title: 'Ready VM added · all replicas recovered', detail: 'Adding recovery-c restores four available GPUs in an allowed region. All eight replicas recover, but there is still not enough capacity for another VM failure there.' },
  { id: 'policy-unknown', fixture: 'regional-boundary', title: 'Policy unavailable · processing paused', detail: 'When policy information becomes unavailable, processing pauses and memory stays reserved. Old permission is not reused. The pause confirmation does not count as a new GPU report.' },
  { id: 'policy-fenced', fixture: 'regional-boundary', title: 'Policy changed · processing stopped', detail: 'The new policy allows no regions. All eight replicas are stopped and their resources released, even though no allowed replacement is available. The displayed GPU measurements are still the previous reports.' },
  { id: 'assessment-stale', fixture: 'baseline', title: 'Recovery analysis · out-of-date inputs', detail: 'The recovery result used older placement inputs. It cannot confirm whether the current fleet could recover from a failure.' },
  { id: 'solver-timeout', fixture: 'baseline', title: 'Optimizer time limit · result unknown', detail: 'The optimizer ran out of time. This does not prove a plan is impossible. No new plan is saved; previously allowed work continues.' },
  { id: 'feed-stale', fixture: 'baseline', title: 'Updates disconnected · previous data shown', detail: 'Previously received data stays visible but is marked out of date. Actions are disabled until current data is available.' },
  { id: 'query-error', fixture: 'baseline', title: 'Policy updates unavailable', detail: 'Policy updates failed. Other data stays visible, but previous policy decisions cannot confirm current permission.' },
  { id: 'bootstrap', fixture: 'baseline', title: 'Startup · waiting for initial data', detail: 'The saved plan remains, but processing, GPU report status and policy permission are unknown until initialization completes.' },
] as const;

const fleetRows = (rows: MockRows) => [rows['ui-placements'][0], rows['ui-resilience'][0], rows['ui-status'][0]];
// The configuration changed: the database counts a new revision, which every fleet row carries.
function reconfigure(rows: MockRows) {
  const revision = String(BigInt(text(rows['ui-status'][0], 'config_revision')) + 1n);
  for (const row of fleetRows(rows)) row.config_revision = revision;
}
// The optimizer solved the current inputs: the fleet rows name that solve.
function solved(rows: MockRows, name: string) {
  for (const row of fleetRows(rows)) row.scheduling_signature = `mock-solve-${name}`;
}
// Records a decision as the control service does: next in sequence, stamped with the revision and solve it judged.
function record(rows: MockRows, decision: ResultRow) {
  const status = rows['ui-status'][0];
  const sequence = rows['ui-decisions'].reduce((latest, row) => BigInt(text(row, 'sequence')) > latest ? BigInt(text(row, 'sequence')) : latest, 0n) + 1n;
  rows['ui-decisions'].unshift({
    moved_replicas: null, new_replicas: null, retained_replicas: null,
    pre_plan_free_memory_mib: null, pre_plan_largest_gap_mib: null, moves: [], plan_version: null,
    ...decision, sequence: String(sequence),
    config_revision: status.config_revision, scheduling_signature: status.scheduling_signature,
  });
}
function setChecking(rows: MockRows) {
  Object.assign(rows['ui-resilience'][0], { status: 'checking', placement_status: null, workers: [], regions: [] });
}
// The control service's summaries of a diagnostic decision; each is also the message of its timeline event.
const noCompletePlan = 'No complete assignment satisfies resources, compatibility, policy and VM separation';
const timeLimit = 'the solve time limit was reached';
// A VM is powered off or stops reporting. Neither is a timeline event: the graph records plans and replica changes.
function lose(rows: MockRows, host: string, poweredOff: boolean, expired: boolean) {
  for (const g of rows['ui-gpus'].filter(g => g.host_id === host)) {
    if (poweredOff) g.powered_on = false;
    else g.reporting_enabled = false;
    g.telemetry_revision = '2'; g.sample_age_ms = expired ? 5200 : 4800;
    g.health = expired ? 'unreachable' : 'healthy';
  }
  reconfigure(rows);
  if (poweredOff) rows['ui-placements'][0].actual = records(rows['ui-placements'][0], 'actual')
    .filter(a => findRow(rows['ui-gpus'], 'gpu_id', text(a, 'gpu_id')).host_id !== host);
  if (expired) setChecking(rows);
}
function fullPlan(rows: MockRows, layout: [string, number, string, number][]): ResultRow[] {
  return layout.map(([name, index, host, slot]) => allocation(findRow(rows['ui-workloads'], 'name', name), index, `mock-${host}-${slot}`));
}
function recoveredLayout(a: string, b: string): [string, number, string, number][] {
  return [
    ['assistant', 0, a, 0], ['chat', 0, a, 1], ['embeddings', 0, a, 1], ['reranker', 0, a, 1],
    ['assistant', 1, b, 0], ['chat', 1, b, 1], ['embeddings', 1, b, 1], ['reranker', 1, b, 1],
  ];
}
// The control service saves the optimizer's solution as the next plan version and records the decision.
function commit(rows: MockRows, desired: ResultRow[], version = '2') {
  const before = records(rows['ui-placements'][0], 'desired');
  const moved = desired.filter(a => before.some(b => b.id === a.id && b.gpu_id !== a.gpu_id));
  const added = desired.filter(a => !before.some(b => b.id === a.id));
  const free = rows['ui-gpus'].filter(g => g.health === 'healthy' && g.scheduling_enabled).map(g =>
    Math.max(0, number(g, 'memory_mib') - number(g, 'background_memory_mib')
      - before.filter(a => a.gpu_id === g.gpu_id).reduce((sum, a) => sum + number(a, 'memory_mib'), 0)));
  const decisionId = `mock-decision-${version}`;
  const summary = `Plan v${version} places ${desired.length} replicas: ${moved.length} existing replicas moved and ${added.length} new replicas placed.`;
  // The decision names the solve that proposed the plan; saving the plan makes the optimizer solve again.
  record(rows, {
    decision_id: decisionId, plan_version: version, stage: 'committed', outcome: 'feasible',
    reason_codes: ['scheduling-input-changed'], summary,
    moved_replicas: moved.length, new_replicas: added.length, retained_replicas: desired.length - moved.length - added.length,
    pre_plan_free_memory_mib: free.reduce((sum, memory) => sum + memory, 0),
    pre_plan_largest_gap_mib: Math.max(0, ...free),
    moves: [...moved.map(a => ({ replica_id: a.id, from_gpu_id: before.find(b => b.id === a.id)?.gpu_id ?? null,
      to_gpu_id: a.gpu_id, reason: 'moved-for-complete-feasible-plan' })),
    ...added.map(a => ({ replica_id: a.id, from_gpu_id: null, to_gpu_id: a.gpu_id, reason: 'new-replica' }))],
  });
  Object.assign(rows['ui-placements'][0], { desired, desired_plan_version: version, decision_id: decisionId });
  rows['ui-status'][0].plan_version = version;
  solved(rows, `plan-${version}`);
  raise(rows, 'committed', summary, decisionId, version);
}
// The simulator applies the saved plan. With `fresh`, the GPUs have also reported since; no event records a report.
function apply(rows: MockRows, fresh: boolean) {
  applyPlan(rows);
  if (fresh) {
    measure(rows, text(rows['ui-placements'][0], 'desired_plan_version'));
    for (const g of rows['ui-gpus'].filter(g => g.powered_on && g.reporting_enabled)) g.report_sequence = String(BigInt(text(g, 'report_sequence')) + 1n);
  }
}
function recoveryEvidence(rows: MockRows, permittedHosts: string[]) {
  const hosts = [...new Set(rows['ui-gpus'].filter(g => g.health === 'healthy').map(g => text(g, 'host_id')))];
  const regions = [...new Set(rows['ui-gpus'].filter(g => g.health === 'healthy').map(g => text(g, 'region')))];
  Object.assign(rows['ui-resilience'][0], { status: 'current', placement_status: 'optimal',
    workers: hosts.map(excluded => ({ excluded, feasible: !permittedHosts.includes(excluded),
      detail: permittedHosts.includes(excluded) ? 'Losing this VM leaves 150 demand units for workloads needing 260.' : 'Losing this spare VM does not reduce capacity in the allowed regions.' })),
    regions: regions.map(excluded => ({ excluded, feasible: excluded === 'eastus',
      detail: excluded === 'eastus' ? 'The capacity in allowed North Europe remains available.' : 'No other allowed region has available capacity.' })),
  });
}

export function snapshot(id: string): MockRows {
  const scene = scenarios.find(s => s.id === id);
  if (!scene) throw new Error(`Unknown preview snapshot: ${id}`);
  const rows = fixture(scene.fixture);
  const p = rows['ui-placements'][0];
  const r = rows['ui-resilience'][0];
  const status = rows['ui-status'][0];
  if (!['healthy', 'fragmented', 'regional'].includes(id)) solved(rows, id);
  if (['reports-paused', 'reports-expired', 'power-off', 'worker-lost', 'worker-recovered'].includes(id)) {
    lose(rows, 'inference-a', !id.startsWith('reports'), ['reports-expired', 'worker-lost', 'worker-recovered'].includes(id));
    if (id === 'worker-recovered') {
      const desired = fullPlan(rows, [
        ['assistant', 1, 'inference-b', 0], ['assistant', 0, 'inference-c', 1],
        ['chat', 0, 'inference-b', 1], ['chat', 1, 'inference-c', 0],
        ['embeddings', 0, 'inference-b', 1], ['embeddings', 1, 'inference-c', 0],
        ['reranker', 0, 'inference-b', 1], ['reranker', 1, 'inference-c', 0],
      ]);
      commit(rows, desired); apply(rows, true);
      recoveryEvidence(rows, ['inference-b', 'inference-c']);
    }
  }
  if (['fragmentation-requested', 'plan-committed', 'plan-applied', 'plan-confirmed'].includes(id)) {
    const assistant = workload('mock-assistant', 'assistant', 'assistant-v1', 1, false);
    rows['ui-workloads'].push(assistant);
    rows['ui-policy'].push({ ...rows['ui-policy'][0], id: 'mock-assistant/eu-primary', workload_id: 'mock-assistant',
      input_fingerprint: 'mock-input-assistant' });
    reconfigure(rows);
    setChecking(rows);
    // Until a plan with the new replica is saved, the saved plan and the running replicas stay as they are.
    if (id !== 'fragmentation-requested') {
      const desired = records(p, 'desired').map(a => a.id === 'mock-chat-alpha/0' ? { ...a, gpu_id: 'mock-inference-c-1' } : a);
      desired.push(allocation(assistant, 0, 'mock-inference-a-0'));
      commit(rows, desired);
    }
    if (id === 'plan-applied' || id === 'plan-confirmed') apply(rows, id === 'plan-confirmed');
  }
  if (id === 'tenant-demand' || id === 'tenant-restored') {
    const w = workload('mock-tenant-chat', 'tenant-chat', 'chat-v1', 2, false);
    rows['ui-workloads'].push(w);
    rows['ui-policy'].push({ ...rows['ui-policy'][0], id: `${w.workload_id}/eu-primary`, workload_id: w.workload_id, input_fingerprint: 'mock-tenant-input' });
    const desired = records(p, 'desired');
    desired.push(allocation(w, 0, 'mock-inference-a-1'), allocation(w, 1, 'mock-inference-c-1'));
    if (id === 'tenant-restored') rows['ui-gpus'].push(gpu('inference-d', 'eu-primary', 0), gpu('inference-d', 'eu-primary', 1));
    reconfigure(rows);
    commit(rows, desired); apply(rows, true);
    r.workers = ['inference-a', 'inference-b', 'inference-c', ...(id === 'tenant-restored' ? ['inference-d'] : [])]
      .map(excluded => ({ excluded, feasible: id === 'tenant-restored', detail: id === 'tenant-demand'
        ? 'Workloads need 320 demand units, but only 300 would remain after this VM failure.' : 'Six surviving GPUs can fit 320 demand units while keeping replicas on different VMs.' }));
  }
  if (['region-recovered', 'regional-infeasible', 'regional-restored'].includes(id)) {
    for (const host of ['inference-a', 'inference-b', 'inference-c']) lose(rows, host, true, true);
    commit(rows, fullPlan(rows, recoveredLayout('recovery-a', 'recovery-b')));
    apply(rows, true);
    recoveryEvidence(rows, ['recovery-a', 'recovery-b']);
    if (id !== 'region-recovered') {
      lose(rows, 'recovery-a', true, true);
      Object.assign(r, { status: 'current', placement_status: 'infeasible', workers: ['recovery-b', 'us-a', 'us-b'].map(excluded => ({ excluded, feasible: false, detail: 'There is already too little capacity in allowed regions. Another failure cannot improve that.' })),
        regions: [{ excluded: 'northeurope', feasible: false, detail: 'No GPU in an allowed region would remain.' }, { excluded: 'eastus', feasible: false, detail: 'There is already too little capacity in allowed regions.' }],
        capacity_only_feasible: true });
      record(rows, { decision_id: 'mock-infeasible', outcome: 'infeasible', stage: 'diagnostic', summary: noCompletePlan, reason_codes: ['no-complete-plan'] });
      raise(rows, 'infeasible', noCompletePlan, 'mock-infeasible', null);
    }
    if (id === 'regional-restored') {
      rows['ui-gpus'].push(gpu('recovery-c', 'eu-recovery', 0, 'northeurope'), gpu('recovery-c', 'eu-recovery', 1, 'northeurope'));
      reconfigure(rows);
      commit(rows, fullPlan(rows, recoveredLayout('recovery-c', 'recovery-b')), '3');
      apply(rows, true); recoveryEvidence(rows, ['recovery-b', 'recovery-c']);
    }
  }
  if (['policy-unknown', 'policy-fenced', 'bootstrap'].includes(id)) {
    const unknown = id !== 'policy-fenced';
    for (const pair of rows['ui-policy']) Object.assign(pair, { authorization: unknown ? 'unknown' : 'deny',
      current: !unknown, error: unknown ? 'Policy input unavailable' : null, reasons: unknown ? [] : ['region-not-permitted'],
      policy_revision: '2', allowed_regions: unknown ? pair.allowed_regions : [], policy_hash: unknown ? pair.policy_hash : 'mock-policy-hash-updated' });
    Object.assign(r, { status: unknown ? 'checking' : 'current', placement_status: unknown ? null : 'infeasible', workers: [], regions: [],
      capacity_only_feasible: unknown ? null : true });
    if (!unknown) {
      r.workers = rows['ui-gpus'].filter(g => g.slot === 0).map(g => ({ excluded: g.host_id, feasible: false, detail: 'Current policy allows no region.' }));
      r.regions = rows['ui-clusters'].map(c => ({ excluded: c.region, feasible: false, detail: 'Current policy allows no region.' }));
    }
    status.policy_rules = records(status, 'policy_rules').map(rule => ({ ...rule,
      revision: '2', allowed_regions: unknown ? rule.allowed_regions : [] }));
    status.policy_rules_current = !unknown;
    reconfigure(rows);
    if (id === 'bootstrap') {
      // A simulator that is starting has run nothing and reported only its own state; the saved plan and the
      // control service's events are in the database.
      status.inputs_ready = false;
      p.actual = []; p.applied_plan_version = null;
      rows['ui-timeline'] = rows['ui-timeline'].filter(event => event.component_id === 'control');
      raise(rows, 'component-status', 'simulator: awaiting-source-bootstrap', null, null);
      for (const g of rows['ui-gpus']) {
        g.health = 'unknown';
        for (const field of ['sample_age_ms', 'sample_plan_version', 'report_sequence', 'managed_memory_mib', 'managed_compute_units',
          'reported_background_compute_units', 'background_memory_allocated_mib', 'modeled_memory_used_mib', 'total_compute_units', 'busy_percent',
          'report_time_ms', 'sample_inventory_revision', 'sample_telemetry_revision', 'reported_background_memory_requested_mib']) g[field] = null;
      }
    } else {
      // The simulator pauses a replica whose permission it cannot establish and stops one the policy denies, at once.
      const before = records(p, 'actual'), at = nextMoment(rows);
      p.actual = before.map(a => ({ ...a, state: unknown ? 'suspended' : 'fenced', acknowledged_at_ms: at,
        reason: unknown ? 'policy-pending' : 'policy-denied', input_fingerprint: unknown ? null : 'mock-denied-input' }));
      reportExecutions(rows, before, at);
    }
    // With no allowed region the optimizer finds no plan, and the control service records that. Without current
    // policy decisions it records nothing.
    if (!unknown) {
      record(rows, { decision_id: `mock-${id}`, stage: 'diagnostic', outcome: 'infeasible', summary: noCompletePlan, reason_codes: ['no-complete-plan'] });
      raise(rows, 'infeasible', noCompletePlan, `mock-${id}`, null);
    }
  }
  if (id === 'solver-timeout') {
    Object.assign(r, { status: 'current', placement_status: 'limit', workers: [], regions: [] });
    record(rows, { decision_id: 'mock-timeout', stage: 'diagnostic', outcome: 'unknown', summary: timeLimit, reason_codes: ['solver-unknown'] });
    raise(rows, 'solver-unknown', timeLimit, 'mock-timeout', null);
  }
  if (id === 'assessment-stale') r.scheduling_signature = 'mock-solve-older';
  bindFixtureAuthorizations(rows);
  settle(rows);
  if (id === 'bootstrap') for (const w of rows['ui-workloads']) {
    for (const key of ['running_replicas', 'ready_replicas', 'suspended_replicas', 'fenced_replicas']) w[key] = null;
  }
  for (const key of Object.keys(rows) as QueryId[]) rows[key] = rows[key].map(row => validateRow(key, row));
  return rows;
}
