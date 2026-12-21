// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LiveApp } from './App';
import { fixture, type MockRows } from './mock/fixtures';
import type { QueryId } from './rows';
import { graphPath, parseGraph } from './labGraph';
import { runtimePollMs } from './runtime';

const sdk = vi.hoisted(() => ({
  initialized: true, connected: true, transportError: null as Error | null, retry: vi.fn(),
}));
let rows: MockRows;
let root: Root;
vi.mock('@drasi/react/react', async importOriginal => ({
  ...await importOriginal<typeof import('@drasi/react/react')>(),
  useDrasiClient: () => ({ ...sdk, error: null }),
  useDrasiConnectionStatus: () => ({ connected: sdk.connected, error: sdk.transportError ?? undefined }),
  useDrasiQuery: (id: QueryId) => ({
    data: sdk.initialized ? rows[id] : null, loading: !sdk.initialized,
    stale: false, error: null, status: sdk.initialized ? 'live' : 'initial-loading', retry: vi.fn(),
  }),
}));
// The lab's /graph listing as the control service serves it.
const listed = (states: Record<string, string>, problems: Record<string, string> = {}) => ({
  running: true, settled: true,
  components: Object.entries(states).map(([name, state]) => ({
    name, role: name === 'postgres' ? 'source' : 'continuousModel',
    kind: name === 'postgres' ? 'drasi.source/postgres' : 'drasi.continuous-model/query', state,
    problem: problems[name] ?? null })),
});
const answer = (body: unknown, status = 200) => ({ ok: status === 200, status, json: async () => body }) as Response;
let runtime: () => Promise<Response>;
function systemButton(): HTMLButtonElement {
  const button = [...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'System status');
  if (!button) throw new Error('Missing System status button');
  return button;
}
async function settle() { await act(async () => { await vi.advanceTimersByTimeAsync(0); }); }
function addButton(): HTMLButtonElement {
  const button = [...document.querySelectorAll('button')].find(b => b.textContent === 'Add workload');
  if (!button) throw new Error('Missing Add workload button');
  return button;
}
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(true);
  rows = fixture('baseline');
  sdk.initialized = true;
  sdk.connected = true;
  sdk.transportError = null;
  sdk.retry.mockReset().mockImplementation(() => { sdk.initialized = false; });
  runtime = async () => answer(listed({ postgres: 'Running', tables: 'Running', solver: 'Running' }));
  vi.spyOn(globalThis, 'fetch').mockImplementation(() => runtime());
  const host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.useRealTimers();
  vi.restoreAllMocks(); vi.unstubAllGlobals(); document.body.replaceChildren();
});
it('gates edits immediately when the browser reports offline even with retained live feeds', async () => {
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(false);
  await act(async () => window.dispatchEvent(new Event('offline')));
  expect(addButton().disabled).toBe(true);
  expect(document.body.textContent).toContain('Updates are unavailable or out of date.');
  expect(sdk.retry).not.toHaveBeenCalled();
  await act(async () => window.dispatchEvent(new Event('online')));
  expect(sdk.retry).toHaveBeenCalledOnce();
  expect(addButton().disabled).toBe(true);
  sdk.initialized = true;
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(false);
});
it('starts gated when the browser is already offline', async () => {
  vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(false);
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(true);
});
it('shows the SDK retry error before initial connection eventually succeeds or fails', async () => {
  sdk.initialized = false;
  sdk.connected = false;
  sdk.transportError = new Error('Query metadata request failed: 503');
  await act(async () => root.render(<LiveApp/>));
  expect(document.body.textContent).toContain('Query metadata request failed: 503');
  expect(document.body.textContent).toContain('Updates are unavailable or out of date.');
  expect(addButton().disabled).toBe(true);
  expect([...document.querySelectorAll('button')].find(b => b.textContent === 'Reset scenario')?.disabled).toBe(false);
});
it('gates retained live rows during transport reconnect and reopens only after connection returns', async () => {
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(false);
  sdk.connected = false;
  sdk.transportError = new Error('Connection is being retried');
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(true);
  expect(document.body.textContent).toContain('Connection is being retried');
  sdk.transportError = null;
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(true);
  sdk.connected = true;
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(false);
});
it('observes connectivity changes between rendering and listener registration', async () => {
  vi.spyOn(navigator, 'onLine', 'get').mockReturnValueOnce(true).mockReturnValue(false);
  await act(async () => root.render(<LiveApp/>));
  expect(addButton().disabled).toBe(true);
});
it('removes browser connectivity listeners on unmount', async () => {
  await act(async () => root.render(<LiveApp/>));
  await act(async () => root.unmount());
  window.dispatchEvent(new Event('online'));
  expect(sdk.retry).not.toHaveBeenCalled();
});
it('reads component health from the lab graph listing, same origin and uncached, and shows what it lists', async () => {
  vi.useFakeTimers();
  Object.defineProperty(HTMLDialogElement.prototype, 'showModal', { configurable: true, value() { this.open = true; } });
  Object.defineProperty(HTMLDialogElement.prototype, 'close', { configurable: true, value() { this.open = false; } });
  runtime = async () => answer(listed({ postgres: 'Running', tables: 'Running', solver: 'Failed' }, { solver: 'Solver thread stopped' }));
  await act(async () => root.render(<LiveApp/>));
  await settle();
  expect(fetch).toHaveBeenCalledExactlyOnceWith(graphPath, expect.objectContaining({ cache: 'no-store', credentials: 'same-origin' }));
  expect(graphPath).toBe('/graph');
  expect(systemButton().textContent).toBe('System status · Issue');
  await act(async () => systemButton().click());
  await settle();
  expect(fetch).toHaveBeenCalledTimes(2);
  const dialog = document.querySelector('dialog')!;
  expect([...dialog.querySelectorAll('.component-group h5')].map(node => node.textContent)).toEqual(['Sources', 'Continuous models']);
  expect([...dialog.querySelectorAll('.component')].map(node => node.querySelector('code')?.textContent)).toEqual(['postgres', 'tables', 'solver']);
  expect([...dialog.querySelectorAll('.component b')].map(node => node.textContent)).toEqual(['Running', 'Running', 'Failed']);
  expect(dialog.querySelector('.component p.danger')?.textContent).toBe('Solver thread stopped');
});
it('polls the lab graph listing modestly, keeps the last listing when a request fails and recovers', async () => {
  vi.useFakeTimers();
  await act(async () => root.render(<LiveApp/>));
  await settle();
  expect(systemButton().textContent).toBe('System status');
  await act(async () => { await vi.advanceTimersByTimeAsync(runtimePollMs - 1); });
  expect(fetch).toHaveBeenCalledTimes(1);
  runtime = async () => answer({ error: 'reset in progress' }, 503);
  await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(systemButton().textContent).toBe('System status · Unknown');
  expect(addButton().disabled).toBe(false);
  runtime = async () => { throw new TypeError('Failed to fetch'); };
  await act(async () => { await vi.advanceTimersByTimeAsync(runtimePollMs); });
  expect(systemButton().textContent).toBe('System status · Unknown');
  runtime = async () => answer(listed({ postgres: 'Running', solver: 'Starting' }));
  await act(async () => { await vi.advanceTimersByTimeAsync(runtimePollMs); });
  expect(fetch).toHaveBeenCalledTimes(4);
  expect(systemButton().textContent).toBe('System status · Starting');
});
it('does not poll the lab graph listing while the page is hidden or after unmount', async () => {
  vi.useFakeTimers();
  const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
  await act(async () => root.render(<LiveApp/>));
  await act(async () => { await vi.advanceTimersByTimeAsync(3 * runtimePollMs); });
  expect(fetch).not.toHaveBeenCalled();
  expect(systemButton().textContent).toBe('System status · Unknown');
  visibility.mockReturnValue('visible');
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); await vi.advanceTimersByTimeAsync(0); });
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(systemButton().textContent).toBe('System status');
  await act(async () => root.unmount());
  await vi.advanceTimersByTimeAsync(3 * runtimePollMs);
  expect(fetch).toHaveBeenCalledTimes(1);
  root = createRoot(document.body.appendChild(document.createElement('div')));
});
it('reads the lab graph listing strictly and tolerates a missing kind or problem', () => {
  expect(parseGraph(listed({ postgres: 'Blocked' }, { postgres: 'waits for its replication slot' }))).toEqual({ running: true, settled: true,
    components: [{ name: 'postgres', role: 'source', kind: 'drasi.source/postgres', state: 'Blocked', problem: 'waits for its replication slot' }] });
  expect(parseGraph({ running: false, settled: false, components: [{ name: 'tables', role: 'continuousModel', state: 'Pending' }] }).components)
    .toEqual([{ name: 'tables', role: 'continuousModel', kind: null, state: 'Pending', problem: null }]);
  // A role or state this page does not know is kept as it is.
  expect(parseGraph({ running: true, settled: true, components: [{ name: 'x', role: 'service', kind: null, state: 'FutureState', problem: null }] })
    .components[0]).toMatchObject({ role: 'service', state: 'FutureState' });
  for (const body of [null, [], { success: true, data: listed({ postgres: 'Running' }) }, {},
    { running: true, components: [] }, { running: 'yes', settled: true, components: [] },
    { running: true, settled: true, components: [{ role: 'source', state: 'Running' }] },
    { running: true, settled: true, components: [{ name: 'tables', state: 'Running' }] },
    { running: true, settled: true, components: [{ name: 'tables', role: 'continuousModel' }] },
    { running: true, settled: true, components: [{ name: 'tables', role: 'continuousModel', state: 7 }] },
    { running: true, settled: true, components: [{ name: 'tables', role: 'continuousModel', state: 'Running', problem: 3 }] }]) {
    expect(() => parseGraph(body)).toThrow();
  }
});
