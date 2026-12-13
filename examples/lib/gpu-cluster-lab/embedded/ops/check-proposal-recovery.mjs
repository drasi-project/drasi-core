// Proves that a failure between the graph's plan-proposals reaction and the
// control service loses no plan and saves none twice.
//
// `serve` runs the fault proxy the reaction posts to in this check
// (PLAN_ENDPOINT=http://proposal-faults:8082/proposals). It forwards every
// proposal to the control service and records it; armed, it injects one of:
//   drop-after-commit     the response of the first proposal the service commits is dropped;
//   reject-before-commit  the first proposal that changes the saved plan is answered 503 once, unforwarded;
//   reject-all            every proposal is answered 503, unforwarded, until disarmed.
// Without `serve` the script drives the three cases against the running lab.
import assert from 'node:assert/strict';
import http from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';
import { randomUUID } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { validateRow } from '../../shared/ui/src/rows.ts';

const token = process.env.INTERNAL_TOKEN;
assert.ok(token, 'Internal test authorization is required');
const headers = { authorization: `Bearer ${token}`, 'content-type': 'application/json' };
const control = process.env.DEMO_URL ?? 'http://control:5400';
const faults = process.env.PROPOSAL_FAULTS_URL ?? 'http://proposal-faults:8082';
const proposals = '/internal/placement-proposals';
const kinds = ['drop-after-commit', 'reject-before-commit', 'reject-all'];
// The service refuses a larger proposal; so does the proxy.
const bodyLimit = 1024 * 1024;
// Calls the proxy keeps; a check that needs an older one fails instead of reading a partial record.
const recordLimit = 512;

async function json(base, path, options = {}) {
  const response = await fetch(`${base}${path}`, { headers, signal: AbortSignal.timeout(15_000), ...options });
  const body = await response.json();
  assert.ok(response.ok, `${path}: ${response.status} ${JSON.stringify(body)}`);
  return body;
}
// Query results leave the graph only through reactions: a query's rows are
// the UI SSE reaction's snapshot of it, served through the control service.
async function rows(query) {
  const changes = await json(control, `/snapshot/${query}`);
  return changes.map(change => validateRow(query, change.after));
}
async function until(description, check, timeout = 30_000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (await check()) return;
    await delay(200);
  }
  assert.fail(`Timed out: ${description}`);
}
async function readiness() {
  const response = await fetch(`${control}/health/ready`, { signal: AbortSignal.timeout(15_000) });
  return { status: response.status, body: await response.json() };
}
// Component states come from the management API's listing of the running graph.
async function components() {
  const { data } = await json(control, '/api/v1/instances/gpu-demo/runtime');
  assert.equal(data.running, true, 'The instance must stay running');
  return data.components;
}
function confirmedAt(plan, workloads, version) {
  return plan?.status === 'confirmed'
    && plan.desired_plan_version === version
    && plan.applied_plan_version === version
    && plan.confirmed_plan_version === version
    && workloads.every(w => w.ready_replicas === w.replicas);
}
// The calls the proxy recorded from sequence number `from` on, complete.
async function observed(from) {
  const { calls, next } = await json(faults, '/observed');
  const since = calls.filter(call => call.sequence >= from);
  assert.equal(since.length, next - from, 'The fault proxy no longer holds every call of this case');
  return since;
}
// A retry repeats the delivery: the same `x-drasi-delivery-id` and the same body.
const sameDelivery = (a, b) => a.delivery !== null && a.delivery === b.delivery
  && isDeepStrictEqual(a.proposal, b.proposal);

// Loads the baseline and waits until the graph has nothing left to post: its
// proposal for the loaded plan was forwarded and answered `current`. A fault
// armed after that meets only proposals the case's own command causes.
async function settled() {
  const loaded = await json(control, '/api/demo/presets/baseline', { method: 'POST', signal: AbortSignal.timeout(300_000) });
  assert.equal(loaded.status, 'ready');
  let plan;
  await until('the graph\'s proposal for the saved plan is answered current', async () => {
    const [[row], workloads, [status], { calls }] = await Promise.all([
      rows('ui-placements'), rows('ui-workloads'), rows('ui-status'), json(faults, '/observed'),
    ]);
    const last = calls.at(-1);
    if (!row || !status || !confirmedAt(row, workloads, row.desired_plan_version)) return false;
    if (!last?.forwarded || last.answer?.outcome !== 'current') return false;
    if (String(last.proposal.plan_version) !== row.desired_plan_version
      || String(last.proposal.config_revision) !== status.config_revision) return false;
    plan = row;
    return true;
  }, 60_000);
  return plan;
}
async function arm(fault) {
  const { from } = await json(faults, '/arm', { method: 'POST', body: JSON.stringify({ fault }) });
  return from;
}

// One failed delivery of the proposal that changes the plan: the graph
// retries the same proposal, exactly one plan version is saved and the lab
// becomes ready.
async function single(fault) {
  const before = await settled();
  const next = (BigInt(before.desired_plan_version) + 1n).toString();
  const gpu = (await rows('ui-gpus')).find(g => g.host_id === 'inference-a' && g.slot === 0);
  assert.ok(gpu);
  const from = await arm(fault);
  await json(control, `/api/gpus/${gpu.gpu_id}/telemetry`, {
    method: 'PATCH',
    body: JSON.stringify({ expected_revision: gpu.telemetry_revision, changes: { background_compute_units: 35 } }),
  });
  let plan;
  await until(`${fault}: the plan changed by the measured load is saved, applied and confirmed`, async () => {
    const [[row], workloads] = await Promise.all([rows('ui-placements'), rows('ui-workloads')]);
    if (!row || BigInt(row.desired_plan_version ?? 0) <= BigInt(before.desired_plan_version)) return false;
    if (!confirmedAt(row, workloads, row.desired_plan_version)) return false;
    plan = row;
    return (await readiness()).status === 200;
  }, 60_000);
  assert.equal(plan.desired_plan_version, next, 'A failed delivery must save exactly one plan version');
  assert.equal((await readiness()).body.plan_version, next);
  assert.ok(plan.desired.every(assignment => assignment.gpu_id !== gpu.gpu_id));
  assert.equal(plan.desired.filter(a => before.desired.some(old => old.id === a.id && old.gpu_id !== a.gpu_id)).length, 1);
  const measured = (await rows('ui-gpus')).find(g => g.gpu_id === gpu.gpu_id);
  assert.equal(measured.reported_background_compute_units, 35);
  assert.equal(measured.sample_telemetry_revision, measured.telemetry_revision);

  const calls = await observed(from);
  const injected = calls.filter(call => call.fault === fault);
  assert.equal(injected.length, 1, 'The check must inject the requested failure exactly once');
  const retry = calls.find(call => call.sequence === injected[0].sequence + 1);
  assert.ok(retry, 'The graph must deliver the failed proposal again');
  assert.equal(retry.forwarded, true);
  assert.ok(sameDelivery(retry, injected[0]), 'The retry must be the same delivery with the same body');
  const committed = calls.filter(call => call.answer?.outcome === 'committed');
  assert.equal(committed.length, 1, 'Exactly one proposal may be committed');
  assert.equal(committed[0].answer.plan_version, next);
  assert.equal(committed[0].answer.decision_id, plan.decision_id);
  if (fault === 'reject-before-commit') {
    assert.equal(injected[0].status, 503);
    assert.equal(injected[0].forwarded, false);
    assert.equal(retry.sequence, committed[0].sequence, 'The proposal rejected once must be the one committed');
  } else {
    assert.equal(injected[0].sequence, committed[0].sequence, 'The dropped response must be the one of the commit');
    // The service already saved this proposal's plan: delivered again, it is stale.
    assert.equal(retry.status, 200);
    assert.deepEqual(retry.answer, { outcome: 'superseded', decision_id: null, plan_version: next });
  }
  // The committed proposal can never save a second version, whoever sends it again.
  const again = await json(control, proposals, { method: 'POST', body: JSON.stringify(committed[0].proposal) });
  assert.deepEqual(again, { outcome: 'superseded', decision_id: null, plan_version: next });
  assert.equal((await rows('ui-placements'))[0].desired_plan_version, next);
  assert.equal((await rows('ui-decisions')).filter(d => d.stage === 'committed' && d.plan_version === next).length, 1);
  console.log(`Proposal recovery passed (${fault}): ${calls.length} request(s), the failed proposal delivered again unchanged, one saved version, fresh confirmation and a stale answer for the repeated commit.`);
}

// The service is unreachable for every proposal: nothing is saved and the lab
// is not ready, the configuration can still be edited, the graph paces its
// retries of the one proposal, and the plan is saved when the service answers
// again, with no further input.
async function outage() {
  const before = await settled();
  const next = (BigInt(before.desired_plan_version) + 1n).toString();
  const from = await arm('reject-all');
  const name = 'outage-service';
  await json(control, '/api/workloads', {
    method: 'POST', headers: { ...headers, 'idempotency-key': randomUUID() },
    body: JSON.stringify({ name, profile_id: 'embeddings-v1', replicas: 1, spread_across_domains: true,
      data_profile_id: 'demo-open', purpose: 'demo' }),
  });
  // Holds at every observation until the fault is disarmed.
  const blocked = async () => {
    const [[plan], [status], ready, nodes] = await Promise.all([
      rows('ui-placements'), rows('ui-status'), readiness(), components(),
    ]);
    assert.equal(plan.desired_plan_version, before.desired_plan_version, 'A rejected proposal must not save a plan');
    assert.equal(ready.status, 503, `The lab must not be ready while the new workload has no plan: ${JSON.stringify(ready.body)}`);
    assert.equal(ready.body.code, 'GRAPH_NOT_READY');
    assert.ok(status, 'ui-status must keep its row during the outage');
    // A reaction that retries stays running; a failed one would stop delivering for good.
    assert.equal(nodes.find(node => node.name === 'plan-proposals')?.status, 'Running',
      'The reaction that posts proposals must stay running while it retries');
    for (const node of nodes) {
      assert.notEqual(node.status, 'Error', `${node.name} failed during the outage: ${node.errorMessage ?? ''}`);
    }
  };
  let rejected = [];
  await until('the graph keeps retrying the rejected proposal', async () => {
    await blocked();
    rejected = await observed(from);
    return rejected.length >= 7;
  }, 90_000);
  // Seven attempts without growing delays take well under a second; the
  // graph's backoff (200 ms doubling, jittered down to half) takes over six.
  const span = rejected[6].at - rejected[0].at;
  assert.ok(span >= 3_000, `Seven attempts in ${span} ms: the graph retries without backing off`);

  // The configuration stays editable, and the graph still derives from it.
  assert.equal((await rows('ui-status'))[0].inputs_ready, true,
    'A rejected proposal must not make the configuration read-only');
  const workload = (await rows('ui-workloads')).find(w => w.name === name);
  assert.ok(workload, 'The new workload must reach the graph during the outage');
  const edit = await json(control, `/api/workloads/${workload.workload_id}`, {
    method: 'PATCH', body: JSON.stringify({ expected_revision: workload.revision, changes: { replicas: 2 } }),
  });
  assert.equal(edit.status, 'committed');
  await until('the edit made during the outage reaches the graph', async () => {
    await blocked();
    const current = (await rows('ui-workloads')).find(w => w.workload_id === workload.workload_id);
    return current?.revision === edit.revision && current.replicas === 2;
  });

  await blocked();
  rejected = await observed(from);
  const seconds = (rejected.at(-1).at - rejected[0].at) / 1000;
  assert.ok(rejected.length <= 2 * seconds + 2,
    `${rejected.length} attempts in ${seconds} s: the graph must not retry faster than twice a second on average`);
  for (const call of rejected) {
    assert.equal(call.fault, 'reject-all');
    assert.equal(call.forwarded, false);
    assert.equal(call.status, 503);
    assert.ok(sameDelivery(call, rejected[0]), 'Every attempt of the outage must be the same delivery with the same body');
  }
  await json(faults, '/disarm', { method: 'POST' });
  // No command is sent from here on: the retained proposals alone must lead to the plan.
  let plan;
  await until('the plan is saved, applied and confirmed once the service answers again', async () => {
    const [[row], workloads] = await Promise.all([rows('ui-placements'), rows('ui-workloads')]);
    if (!row || !confirmedAt(row, workloads, next) || row.desired.length !== 10) return false;
    plan = row;
    return (await readiness()).status === 200;
  }, 120_000);
  assert.equal((await readiness()).body.plan_version, next);
  assert.equal(plan.desired.filter(a => a.workload_id === workload.workload_id).length, 2);
  const calls = await observed(from);
  const delivered = calls.find(call => call.fault === null);
  assert.ok(delivered?.forwarded, 'The rejected proposal must be delivered once the service answers again');
  assert.ok(sameDelivery(delivered, rejected[0]), 'The graph must keep the rejected proposal, not replace or drop it');
  assert.equal(delivered.status, 200);
  const committed = calls.filter(call => call.answer?.outcome === 'committed');
  assert.equal(committed.length, 1, 'Exactly one proposal may be committed');
  assert.equal(committed[0].answer.plan_version, next);
  assert.equal(committed[0].answer.decision_id, plan.decision_id);
  console.log(`Proposal outage passed: ${rejected.length} paced attempts of one proposal over ${seconds} s, no saved plan, not ready, an accepted edit, then one saved version and readiness without further input.`);
}

async function readBody(request) {
  const chunks = [];
  let bytes = 0;
  for await (const chunk of request) {
    bytes += chunk.length;
    assert.ok(bytes <= bodyLimit, 'Request exceeds the proposal size limit');
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}
// The saved plan as a proposal names it: comparable whatever the order.
const placements = proposal => (proposal.assignments ?? [])
  .map(a => `${a.workload_id}/${a.replica_index}@${a.gpu_id}`).sort().join(' ');

function serve() {
  let armed = null;
  let next = 0;
  // The assignments of the last proposal the service answered `current` or
  // `committed`: the saved plan, as far as the proxy has seen it.
  let saved = null;
  const calls = [];
  const record = call => {
    calls.push({ sequence: next, at: Date.now(), ...call });
    next += 1;
    if (calls.length > recordLimit) calls.shift();
  };
  const server = http.createServer((request, response) => {
    const handle = async () => {
      if (request.headers.authorization !== headers.authorization) {
        response.writeHead(403).end();
        return;
      }
      response.setHeader('content-type', 'application/json');
      if (request.method === 'POST' && request.url === '/arm') {
        const { fault } = JSON.parse((await readBody(request)).toString('utf8'));
        assert.ok(kinds.includes(fault), `Unknown fault ${fault}`);
        armed = fault;
        response.end(JSON.stringify({ armed, from: next }));
        return;
      }
      if (request.method === 'POST' && request.url === '/disarm') {
        armed = null;
        response.end(JSON.stringify({ armed }));
        return;
      }
      if (request.method === 'GET' && request.url === '/observed') {
        response.end(JSON.stringify({ armed, next, calls }));
        return;
      }
      if (request.method !== 'POST' || request.url !== '/proposals') {
        response.writeHead(404).end();
        return;
      }
      const body = await readBody(request);
      const proposal = JSON.parse(body.toString('utf8'));
      const delivery = request.headers['x-drasi-delivery-id'] ?? null;
      const changesPlan = proposal.status === 'optimal' && saved !== null && placements(proposal) !== saved;
      if (armed === 'reject-all' || (armed === 'reject-before-commit' && changesPlan)) {
        record({ delivery, proposal, forwarded: false, status: 503, answer: null, fault: armed });
        if (armed === 'reject-before-commit') armed = null;
        response.writeHead(503).end(JSON.stringify({ error: 'Injected failure before forwarding to the control service' }));
        return;
      }
      const upstream = await fetch(`${control}${proposals}`, {
        method: 'POST', headers, body, signal: AbortSignal.timeout(15_000),
      });
      const answer = await upstream.json();
      if (upstream.ok && ['current', 'committed'].includes(answer.outcome)) saved = placements(proposal);
      const dropped = armed === 'drop-after-commit' && upstream.ok && answer.outcome === 'committed';
      record({ delivery, proposal, forwarded: true, status: upstream.status, answer, fault: dropped ? armed : null });
      if (dropped) {
        armed = null;
        console.log(`Dropping the response of committed plan ${answer.plan_version}, decision ${answer.decision_id}`);
        response.destroy();
      } else {
        response.writeHead(upstream.status).end(JSON.stringify(answer));
      }
    };
    handle().catch(error => {
      console.error('Proposal fault proxy failed:', error);
      response.destroy(error);
    });
  });
  const address = new URL(faults);
  assert.equal(address.protocol, 'http:', 'The fault listener uses HTTP');
  server.listen(Number(address.port || 80), process.env.PROPOSAL_FAULTS_BIND_HOST ?? '0.0.0.0');
  for (const signal of ['SIGINT', 'SIGTERM']) {
    process.once(signal, () => server.close(() => process.exit(0)));
  }
}

if (process.argv[2] === 'serve') serve();
else {
  for (const fault of ['drop-after-commit', 'reject-before-commit']) await single(fault);
  await outage();
}
