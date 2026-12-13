// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LiveApp } from './App';
import { fixture, type MockRows } from './mock/fixtures';
import type { QueryId } from './rows';
import { parseRuntime, runtimePath, runtimePollMs } from './runtime';

const sdk = vi.hoisted(() => ({
  initialized: true, connected: true, transportError: null as Error | null, retry: vi.fn(),
}));
let rows: MockRows;
let root: Root;
vi.mock('@drasi/react/react', async importOriginal => ({
  ...await importOriginal<typeof import('@drasi/react/react')>(),
  useDrasiClient: () => ({ ...sdk, error: null }),
  useDrasiConnectionStatus: () => ({ connected: sdk.connected, error: sdk.transportError ?? undefined }),
  useDrasiOutput: (id: QueryId) => ({
    data: sdk.initialized ? rows[id] : null, loading: !sdk.initialized,
    stale: false, error: null, status: sdk.initialized ? 'live' : 'initial-loading', retry: vi.fn(),
  }),
}));
// The runtime listing as the Drasi API answers it and the control service proxies it.
const listed = (states: Record<string, string>, errors: Record<string, string> = {}) => ({ success: true, error: null, data: {
  instanceId: 'gpu-demo', runtime: 'computationGraph', running: true, revision: 3, converged: true,
  components: Object.entries(states).map(([name, status]) => ({
    name, id: '00000000-0000-4000-8000-000000000001', role: name === 'postgres' ? 'source' : 'continuousModel', status,
    ...(errors[name] ? { errorMessage: errors[name] } : {}) })),
} });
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
it('reads component health from the runtime listing, same origin and uncached, and shows what it lists', async () => {
  vi.useFakeTimers();
  Object.defineProperty(HTMLDialogElement.prototype, 'showModal', { configurable: true, value() { this.open = true; } });
  Object.defineProperty(HTMLDialogElement.prototype, 'close', { configurable: true, value() { this.open = false; } });
  runtime = async () => answer(listed({ postgres: 'Running', tables: 'Running', solver: 'Error' }, { solver: 'Solver thread stopped' }));
  await act(async () => root.render(<LiveApp/>));
  await settle();
  expect(fetch).toHaveBeenCalledExactlyOnceWith(runtimePath, expect.objectContaining({ cache: 'no-store', credentials: 'same-origin' }));
  expect(runtimePath).toBe('/api/v1/instances/gpu-demo/runtime');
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
it('polls the runtime listing modestly, keeps the last listing when a request fails and recovers', async () => {
  vi.useFakeTimers();
  await act(async () => root.render(<LiveApp/>));
  await settle();
  expect(systemButton().textContent).toBe('System status');
  await act(async () => { await vi.advanceTimersByTimeAsync(runtimePollMs - 1); });
  expect(fetch).toHaveBeenCalledTimes(1);
  runtime = async () => answer({ success: false, data: null, error: 'reset in progress' }, 503);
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
it('does not poll the runtime listing while the page is hidden or after unmount', async () => {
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
it('reads the runtime listing strictly and tolerates what the server leaves out', () => {
  expect(parseRuntime(listed({ postgres: 'Running' }, { postgres: 'lost its slot' }))).toEqual({ running: true, converged: true,
    components: [{ name: 'postgres', role: 'source', status: 'Running', error: 'lost its slot' }] });
  expect(parseRuntime({ success: true, data: { running: false, converged: false, components: [{ name: 'tables' }] } }).components)
    .toEqual([{ name: 'tables', role: null, status: null, error: null }]);
  for (const body of [null, { success: false, data: null, error: 'no such instance' }, { success: true, data: {} },
    { success: true, data: { running: true, converged: true, components: [{ status: 'Running' }] } },
    { success: true, data: { running: true, converged: true, components: [{ name: 'tables', status: 7 }] } }]) {
    expect(() => parseRuntime(body)).toThrow();
  }
});
