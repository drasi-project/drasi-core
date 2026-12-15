import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { architectureEdges as edges, architectureNodes as nodes, databaseTables } from './architectureData';
import { queryIds } from './rows';
import { runtimePath } from './runtime';

// The lab's graph definition is the only file the page is checked against. Each component is a
// two-space-indented entry of its section.
const definition = readFileSync(fileURLToPath(new URL('../../gpu-demo.yaml', import.meta.url)), 'utf8');
const sections: Record<string, string[]> = {};
let section = '';
for (const line of definition.split('\n')) {
  if (line.startsWith('#')) continue;
  const top = line.match(/^(\w+):$/), item = line.match(/^ {2}([\w-]+):$/);
  if (top) sections[section = top[1]] = [];
  else if (/^\S/.test(line)) section = '';
  else if (item && section) sections[section].push(item[1]);
}
const components = [...sections.sources, ...sections.bootstrapProviders, ...sections.continuousModels, ...sections.reactions];
const entry = (name: string) => {
  const start = definition.indexOf(`\n  ${name}:\n`);
  expect(start, name).toBeGreaterThan(-1);
  const rest = definition.slice(start + 1);
  const end = rest.slice(1).search(/\n {2}[\w-]+:\n|\n\S/);
  return end < 0 ? rest : rest.slice(0, end + 1);
};
const kind = (name: string) => entry(name).match(/\n {4}kind: (\S+)/)?.[1] ?? '';
// What a component subscribes to: `- from: x`, `- x` or an inline list.
const inputs = (name: string) => {
  const text = entry(name), inline = text.match(/\n {4}inputs: \[([^\]]*)\]/);
  if (inline) return inline[1].split(',').map(input => input.trim());
  const block = text.match(/\n {4}inputs:\n((?: {4}- .*\n(?: {6}.*\n)*)*)/)?.[1] ?? '';
  return [...block.matchAll(/^ {4}- (?:from: )?([\w-]+)$/gm)].map(match => match[1]);
};
// A query's text, as the page may show it.
const query = (name: string) => {
  const lines = entry(name).split('\n'), start = lines.indexOf('      query: |');
  expect(start, name).toBeGreaterThan(-1);
  const end = lines.findIndex((line, index) => index > start && !line.startsWith('        '));
  return `${lines.slice(start + 1, end).map(line => line.slice(8)).join('\n')}\n`;
};
const node = (id: string) => {
  const found = nodes.find(n => n.id === id);
  if (!found) throw new Error(`Missing architecture node ${id}`);
  return found;
};
const owner = (component: string) => nodes.find(n => n.components.includes(component))?.id;
// The field names a compact contract lists between its braces.
const fields = (schema = '') => schema.slice(schema.indexOf('{') + 1, schema.lastIndexOf('}')).match(/[a-z_]{4,}/g) ?? [];
const queries = sections.continuousModels.filter(name => kind(name) === 'drasi.continuous-model/query');

describe('architecture inventory and contracts', () => {
  it('has distinct identities, meaningful details and resolvable connection endpoints', () => {
    const ids = [...nodes, ...edges].map(item => item.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(new Set(nodes.map(n => `${n.x},${n.y}`)).size).toBe(nodes.length);
    for (const component of nodes) {
      expect(component.title.trim().length).toBeGreaterThan(0);
      for (const value of [component.implementation, component.detail,
        component.input, component.output, component.example, component.note]) expect(value.trim().length).toBeGreaterThan(15);
      expect(component.x).toBeGreaterThan(0);
      expect(component.y).toBeGreaterThan(0);
      expect(component.x).toBeLessThan(1360);
      expect(component.y).toBeLessThan(850);
    }
    for (const edge of edges) {
      expect(edge.sources.length).toBeGreaterThan(0);
      expect(edge.targets.length).toBeGreaterThan(0);
      for (const id of [...edge.sources, ...edge.targets]) expect(nodes.some(n => n.id === id)).toBe(true);
      for (const value of [edge.title, edge.implementation, edge.detail, edge.schema, edge.changes, edge.note]) {
        expect(value.trim().length).toBeGreaterThan(15);
        expect(value).not.toMatch(/undefined|\[object Object\]/);
      }
      for (const path of [edge.path, ...edge.branches ?? [], ...edge.feeders ?? []]) expect(path).toMatch(/^M\d+ \d+( [HV]\d+)+$/);
      // An arrow is drawn for the main path and each branch: one per target.
      expect(1 + (edge.branches?.length ?? 0), edge.id).toBe(edge.targets.length);
      expect(1 + (edge.feeders?.length ?? 0), edge.id).toBe(edge.sources.length);
    }
  });

  it('draws every line from a source to a target, around the other components, with one known crossing', () => {
    type Point = readonly [number, number];
    type Segment = readonly [Point, Point];
    const points = (path: string) => (path.match(/[MHV]\d+(?: \d+)?/g) ?? []).reduce<Point[]>((all, step) => {
      const [first, second] = step.slice(1).split(' ').map(Number), last = all.at(-1) ?? [0, 0];
      return [...all, step[0] === 'M' ? [first, second] : step[0] === 'H' ? [first, last[1]] : [last[0], first]];
    }, []);
    const segments = (path: string) => points(path).slice(1).map((end, index): Segment => [points(path)[index], end]);
    const within = (value: number, a: number, b: number) => value >= Math.min(a, b) && value <= Math.max(a, b);
    const on = (point: Point, [a, b]: Segment) => a[0] === b[0] ? point[0] === a[0] && within(point[1], a[1], b[1])
      : point[1] === a[1] && within(point[0], a[0], b[0]);
    // A node is drawn 216 by 96 around its position (architecture.css).
    const box = (id: string) => ({ left: node(id).x - 108, right: node(id).x + 108, top: node(id).y - 48, bottom: node(id).y + 48 });
    const touches = (point: Point, ids: string[]) => ids.filter(id => {
      const b = box(id);
      return ((point[0] === b.left || point[0] === b.right) && within(point[1], b.top, b.bottom))
        || ((point[1] === b.top || point[1] === b.bottom) && within(point[0], b.left, b.right));
    });
    const lines = edges.flatMap(edge => [edge.path, ...edge.branches ?? [], ...edge.feeders ?? []].flatMap(path =>
      segments(path).map(segment => ({ edge: edge.id, segment }))));
    for (const { edge, segment: [a, b] } of lines) {
      expect(a[0] === b[0] || a[1] === b[1], edge).toBe(true);
      for (const n of nodes) {
        const inside = a[0] === b[0]
          ? a[0] > box(n.id).left && a[0] < box(n.id).right && Math.min(a[1], b[1]) < box(n.id).bottom && Math.max(a[1], b[1]) > box(n.id).top
          : a[1] > box(n.id).top && a[1] < box(n.id).bottom && Math.min(a[0], b[0]) < box(n.id).right && Math.max(a[0], b[0]) > box(n.id).left;
        expect(inside, `${edge} through ${n.id}`).toBe(false);
      }
    }
    for (const edge of edges) {
      const own = [edge.path, ...edge.branches ?? [], ...edge.feeders ?? []];
      const joins = (point: Point, path: string) => own.filter(other => other !== path).some(other => segments(other).some(segment => on(point, segment)));
      const starts: string[] = [], ends: string[] = [];
      for (const path of own) {
        const start = points(path)[0], end = points(path).at(-1)!, feeder = edge.feeders?.includes(path);
        // A branch may leave another line of its edge; a feeder ends on one.
        if (path === edge.path || feeder || !joins(start, path)) starts.push(...touches(start, edge.sources));
        if (feeder) expect(joins(end, path), `${edge.id} ${path}`).toBe(true);
        else ends.push(...touches(end, edge.targets));
        if (path !== edge.path && !feeder && !touches(start, edge.sources).length) expect(joins(start, path), `${edge.id} ${path}`).toBe(true);
      }
      expect([...new Set(starts)].sort(), edge.id).toEqual([...edge.sources].sort());
      expect([...ends].sort(), edge.id).toEqual([...edge.targets].sort());
    }
    const crossings = lines.flatMap((first, index) => lines.slice(index + 1).filter(second => {
      const [[a, b], [c, d]] = [first.segment, second.segment];
      if (first.edge === second.edge) return false;
      const vertical = a[0] === b[0], other = c[0] === d[0];
      if (vertical === other) return vertical ? a[0] === c[0] && Math.max(Math.min(a[1], b[1]), Math.min(c[1], d[1])) <= Math.min(Math.max(a[1], b[1]), Math.max(c[1], d[1]))
        : a[1] === c[1] && Math.max(Math.min(a[0], b[0]), Math.min(c[0], d[0])) <= Math.min(Math.max(a[0], b[0]), Math.max(c[0], d[0]));
      const [v, h] = vertical ? [first.segment, second.segment] : [second.segment, first.segment];
      return within(v[0][0], h[0][0], h[1][0]) && within(h[0][1], v[0][1], v[1][1]);
    }).map(second => [first.edge, second.edge].sort().join(' × ')));
    expect(crossings).toEqual(['decisions × evidence']);
  });

  it('stands for every component of the definition exactly once, with the kind the definition gives it', () => {
    expect(nodes.flatMap(n => n.components).sort()).toEqual([...components].sort());
    const role = (name: string) => sections.sources.includes(name) || sections.bootstrapProviders.includes(name) ? 'source'
      : sections.reactions.includes(name) ? 'reaction' : queries.includes(name) ? 'query' : 'continuous-model';
    for (const n of nodes) {
      if (n.kind === 'client' || n.kind === 'service') expect(n.components, n.id).toEqual([]);
      else expect(n.components.length, n.id).toBeGreaterThan(0);
      // A node that pairs a query with the model it feeds is shown as that model.
      if (n.components.length) expect(n.components.map(role), n.id).toContain(n.kind);
      for (const name of n.components) {
        expect(n.implementation, name).toContain(kind(name));
        if (!/^ui-/.test(name)) expect(n.implementation, name).toContain(name);
        const stateStore = entry(name).match(/\n {4}stateStore: (\S+)/)?.[1];
        if (stateStore) expect(n.implementation).toContain(`${stateStore} (${kind(stateStore)})`);
      }
      expect(n.queryIds ?? [], n.id).toEqual(n.components.filter(name => queries.includes(name)));
    }
    expect(sections.stateStores).toEqual(['gpu-db-indexes']);
    expect(node('postgres').components).toEqual(['postgres', entry('postgres').match(/bootstrap: \{provider: ([\w-]+)\}/)?.[1]]);
  });

  it('covers all twenty-one queries once and the nine the dashboard subscribes to', () => {
    const declared = nodes.flatMap(n => n.queryIds ?? []);
    expect(declared).toHaveLength(21);
    expect([...declared].sort()).toEqual([...queries].sort());
    expect(node('views').queryIds).toEqual(queryIds);
    expect([...inputs('gpu-demo-ui')].sort()).toEqual([...queryIds].sort());
    expect(kind('gpu-demo-ui')).toBe('drasi.reaction/sse');
  });

  it('draws only connections the definition declares and leaves none of them out', () => {
    const declared = components.flatMap(to => inputs(to).map(from => `${from} -> ${to}`));
    const drawn = edges.flatMap(edge => edge.connections.map(([from, to]) => `${from} -> ${to}`));
    expect(new Set(drawn).size).toBe(drawn.length);
    for (const edge of edges) {
      for (const [from, to] of edge.connections) {
        expect(declared, edge.id).toContain(`${from} -> ${to}`);
        expect(edge.sources, `${edge.id}: ${from}`).toContain(owner(from));
        expect(edge.targets, `${edge.id}: ${to}`).toContain(owner(to));
      }
      if (edge.connections.length) {
        // Every end the edge is drawn to has a real connection behind it.
        expect([...new Set(edge.connections.map(([from]) => owner(from)))].sort(), edge.id).toEqual([...edge.sources].sort());
        expect([...new Set(edge.connections.map(([, to]) => owner(to)))].sort(), edge.id).toEqual([...edge.targets].sort());
        expect(edge.kind, edge.id).toBe(edge.connections.every(([from]) => queries.includes(from)) ? 'rows' : 'graph');
        expect(edge.connections.some(([from]) => queries.includes(from)) && edge.kind === 'graph', edge.id).toBe(false);
      } else {
        // What is not a connection of the graph is HTTP, SQL or replication, to or from something outside it.
        expect(edge.kind, edge.id).toBe('transport');
        expect([...edge.sources, ...edge.targets].some(id => node(id).components.length === 0), edge.id).toBe(true);
      }
    }
    // A connection inside one node is described by that node; every other one is an edge.
    const within = declared.filter(connection => { const [from, to] = connection.split(' -> '); return owner(from) === owner(to); });
    expect(within.sort()).toEqual(['capacity-evidence -> placement-context', 'placement-gpus -> capacity-evidence',
      'placement-pairs -> policy', 'policy-evidence -> placement-context']);
    expect([...drawn, ...within].sort()).toEqual([...declared].sort());
  });

  it('describes the plugins, the tables and the routes the definition names', () => {
    const own = components.filter(name => !kind(name).startsWith('drasi.'));
    expect(own).toEqual(['simulator']);
    expect(kind('simulator')).toBe('gpu-lab.continuous-model/telemetry-simulator');
    expect(node('simulator').implementation).toContain('gpu-lab.continuous-model/telemetry-simulator');
    expect(kind('tables')).toBe('drasi.continuous-model/stateful-middleware');
    expect(kind('policy')).toBe('drasi.continuous-model/policy');
    expect(kind('solver')).toBe('drasi.continuous-model/optimization');
    expect(kind('capacity-check')).toBe('drasi.continuous-model/optimization');
    expect(kind('plan-proposals')).toBe('drasi.reaction/http');
    for (const module of entry('policy').matchAll(/- name: (\S+\.rego)/g)) expect(node('policy').detail).toContain(module[1]);
    const published = entry('postgres').split('      tableKeys:')[0].split('      tables:\n')[1].match(/[a-z_]+/g);
    expect(databaseTables.map(([table]) => table)).toEqual(published);
    for (const table of published ?? []) {
      expect(node('database').schema).toContain(table);
      expect(edges.find(e => e.id === 'replication')?.schema).toContain(table);
    }
    expect(entry('postgres')).toContain('publication: gpu_demo_publication');
    expect(node('database').implementation).toContain('gpu_demo_publication');
    expect(entry('plan-proposals')).toContain('url: ${env:PLAN_ENDPOINT}');
    expect(node('proposals').output).toContain('${env:PLAN_ENDPOINT}');
    expect(entry('gpu-demo-ui')).toContain('ssePath: /events');
    expect(node('delivery').output).toContain('/events');
    expect(node('control').output).toContain(runtimePath);
    expect(edges.find(e => e.id === 'updates')?.schema).toContain(runtimePath);
  });

  it('shows query text exactly as the definition has it', () => {
    expect(node('planning').schema).toBe(query('placement-gpus'));
    expect(node('proposal').schema).toBe(query('placement-proposal'));
    expect(node('views').schema).toBe(query('ui-status'));
    const status = fields(edges.find(e => e.id === 'results')?.schema), proposal = fields(edges.find(e => e.id === 'proposal-rows')?.schema);
    expect(status).toHaveLength(9);
    for (const field of status) expect(query('ui-status'), field).toMatch(new RegExp(`AS ${field}\\b`));
    // The proposal's assignments are the solution the solver lists on its status row: the properties of its assignment rows.
    expect(entry('solver')).toContain('statusSolution: true');
    const solution = entry('solver').match(/label: PlacementAssignment\n +properties: \[([^\]]+)\]/)?.[1].split(', ') ?? [];
    expect(solution).toHaveLength(3);
    expect(proposal).toHaveLength(9 + solution.length);
    expect(proposal.slice(-solution.length)).toEqual(solution);
    for (const field of proposal.slice(0, -solution.length)) expect(query('placement-proposal'), field).toMatch(new RegExp(`AS ${field}\\b`));
    expect(query('placement-proposal')).toContain('s.solution AS assignments');
    expect(fields(edges.find(e => e.id === 'solution')?.schema).slice(-solution.length)).toEqual(solution);
  });

  it('says nothing about components and columns the graph no longer has', () => {
    const page = JSON.stringify([nodes, edges]);
    expect(page).not.toMatch(/observation_epoch|policy_signature|config_fingerprint|policy_bundle_hash|scenario_ready/);
    expect(page).not.toMatch(/CandidatePlan|FleetConfiguration|PlanAssignment|input-configuration|simulation-inputs|planner-|plan-output|plan-writer|runtime-context/);
    expect(page).not.toMatch(/gpu\.lab\/(?!telemetry-simulator)/);
    expect(page).not.toMatch(/gpu_placements|hub|observer/i);
  });
});
