// The lab's own description of its graph, which the control service serves at the page's origin:
// GET /graph → { running, settled, components: [{ name, role, kind, state, problem }] }
// The path, the type and the parser of this endpoint live only here.

export const graphPath = '/graph';
export const graphRequest: RequestInit = { cache: 'no-store', credentials: 'same-origin' };

// DrasiLib's component states, spelled as the endpoint writes them.
export const componentStates = ['Pending', 'Creating', 'Blocked', 'CreationFailed', 'Stopped', 'Starting',
  'Running', 'Quiescing', 'Quiesced', 'Stopping', 'Failed', 'Disposing'] as const;

export type GraphComponent = {
  name: string;
  // source, continuousModel or reaction; other roles are kept as they are.
  role: string;
  kind: string | null;
  // One of componentStates; any other string is kept and counts as not running.
  state: string;
  // What the component waits for, or why it failed.
  problem: string | null;
};
export type LabGraph = {
  // The instance is started.
  running: boolean;
  // False while the graph applies a change.
  settled: boolean;
  components: GraphComponent[];
};

// running: ready. attention: built and not running, or failed. changing: on its way to running or
// changing for a graph update. unknown: a state this page does not know.
export type StateClass = 'running' | 'attention' | 'changing' | 'unknown';
const attention: readonly string[] = ['CreationFailed', 'Failed', 'Stopped'];
const starting: readonly string[] = ['Pending', 'Creating', 'Blocked', 'Starting'];
export function stateClass(state: string): StateClass {
  if (state === 'Running') return 'running';
  if (attention.includes(state)) return 'attention';
  return (componentStates as readonly string[]).includes(state) ? 'changing' : 'unknown';
}
// The changing states in which a component is being built or started, not changed.
export function isStarting(state: string): boolean {
  return starting.includes(state);
}

function field(record: object, key: string): unknown {
  return key in record ? (record as Record<string, unknown>)[key] : undefined;
}
function text(record: object, key: string): string {
  const value = field(record, key);
  if (typeof value !== 'string' || !value) throw new Error(`Invalid graph component ${key}`);
  return value;
}
function optionalText(record: object, key: string): string | null {
  const value = field(record, key);
  if (value === undefined || value === null) return null;
  if (typeof value !== 'string') throw new Error(`Invalid graph component ${key}`);
  return value;
}

export function parseGraph(body: unknown): LabGraph {
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new Error('Invalid graph status response');
  const running = field(body, 'running'), settled = field(body, 'settled'), components = field(body, 'components');
  if (typeof running !== 'boolean' || typeof settled !== 'boolean' || !Array.isArray(components)) {
    throw new Error('Invalid graph status response');
  }
  return {
    running, settled,
    components: components.map((component: unknown) => {
      if (!component || typeof component !== 'object' || Array.isArray(component)) throw new Error('Invalid graph component');
      return {
        name: text(component, 'name'), role: text(component, 'role'), kind: optionalText(component, 'kind'),
        state: text(component, 'state'), problem: optionalText(component, 'problem'),
      };
    }),
  };
}
