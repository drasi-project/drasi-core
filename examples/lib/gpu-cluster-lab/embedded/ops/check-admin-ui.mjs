import assert from 'node:assert/strict';

const drasi = process.env.DRASI_URL ?? 'http://localhost:8080';
async function get(path) {
  const response = await fetch(`${drasi}${path}`, { signal: AbortSignal.timeout(15_000) });
  assert.equal(response.status, 200, `${path}: HTTP ${response.status}`);
  return response;
}
async function json(path) {
  const body = await (await get(path)).json();
  assert.equal(body.success, true, `${path}: unsuccessful response`);
  return body.data;
}

const root = await fetch(drasi, { redirect: 'manual', signal: AbortSignal.timeout(15_000) });
assert.equal(root.status, 307);
// The lab's own host opens the admin UI on its one instance; Drasi Server opens the UI's start page.
assert.match(root.headers.get('location') ?? '', /^\/ui\/(\?instance=gpu-demo)?$/);
for (const path of ['/ui', '/ui/', '/ui/?instance=gpu-demo']) {
  const response = await get(path);
  assert.match(response.headers.get('content-type') ?? '', /text\/html/);
  const html = await response.text();
  assert.match(html, /<title>Drasi Server<\/title>/);
  const assets = [...html.matchAll(/(?:src|href)="(\/ui\/[^"]+\.(?:js|css))"/g)]
    .map(match => match[1]);
  assert.ok(assets.some(asset => asset.endsWith('.js')), 'Missing built JavaScript');
  assert.ok(assets.some(asset => asset.endsWith('.css')), 'Missing built CSS');
  for (const asset of assets) {
    const result = await get(asset);
    assert.match(result.headers.get('content-type') ?? '',
      asset.endsWith('.css') ? /text\/css/ : /(?:text|application)\/javascript/);
    assert.ok((await result.arrayBuffer()).byteLength > 0, `${asset}: empty asset`);
  }
}
const missing = await fetch(`${drasi}/ui/assets/missing-admin-ui-test.js`,
  { signal: AbortSignal.timeout(15_000) });
assert.equal(missing.status, 404, 'Missing assets must not return HTML');
const instances = await json('/api/v1/instances');
assert.deepEqual(instances.map(instance => instance.id), ['gpu-demo']);
const base = '/api/v1/instances/gpu-demo';
// Each collection lists its components as their definition entries; `exact` adds each component's ID,
// and a component is read by its name or by that ID.
for (const kind of ['sources', 'continuous-models', 'reactions']) {
  const components = await json(`${base}/${kind}?exact=true`);
  assert.ok(components.length > 0, `No ${kind} found`);
  for (const component of components.filter(component => !component.name.startsWith('__'))) {
    assert.match(component.id ?? '', /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/, `${component.name}: missing component ID`);
    assert.ok(component.kind, `${component.name}: missing kind`);
    for (const key of [component.name, component.id]) {
      const one = await json(`${base}/${kind}/${encodeURIComponent(key)}?exact=true`);
      assert.deepEqual(one, component, `${component.name}: read by ${key}`);
    }
  }
}
const source = await json(`${base}/sources/postgres`);
assert.equal(source.kind, 'drasi.postgres/transactions');
assert.equal(source.config.publication, 'gpu_demo_publication');
// Query results leave the graph only through reactions: read the UI's SSE
// reaction's snapshot of ui-status through the control service.
const snapshot = await fetch(`${process.env.DEMO_URL ?? 'http://localhost:5400'}/snapshot/ui-status`,
  { signal: AbortSignal.timeout(15_000) });
assert.equal(snapshot.status, 200, 'No ui-status snapshot from the SSE reaction');
assert.ok((await snapshot.json()).length > 0, 'No live status query results');
const runtime = await json(`${base}/runtime`);
assert.equal(runtime.running, true);
for (const name of ['postgres', 'tables', 'simulator', 'plan-proposals', 'gpu-demo-ui']) {
  const component = runtime.components.find(component => component.name === name);
  assert.equal(component?.status, 'Running', `${name}: ${component?.errorMessage ?? 'not running'}`);
}
const reaction = await json(`${base}/reactions/gpu-demo-ui`);
assert.equal(reaction.kind, 'drasi.network/sse-reaction');
console.log('Drasi admin UI passed: HTML, bundled JS/CSS, live component details, query results through the SSE reaction and runtime inspection; no state mutation.');
