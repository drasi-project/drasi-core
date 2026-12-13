import { useCallback, useEffect, useState } from 'react';
import type { StatusTone } from './labels';

// The instance's runtime listing, as the control service proxies it from the Drasi API:
// { success: true, data: { instanceId, runtime, running, revision, converged,
//   components: [{ name, id?, role?, status?, errorMessage?, owner? }] }, error: null }
export const runtimePath = '/api/v1/instances/gpu-demo/runtime';
export const runtimePollMs = 5000;

export type RuntimeComponent = { name: string; role: string | null; status: string | null; error: string | null };
export type InstanceRuntime = { running: boolean; converged: boolean; components: RuntimeComponent[] };
export type RuntimeView = {
  // The last listing received; null until one arrives.
  data: InstanceRuntime | null;
  loading: boolean;
  // Why the latest request failed. `data`, when present, is then the last listing received.
  error: string | null;
  refresh: () => void;
};
export const unavailableRuntime: RuntimeView = { data: null, loading: false, error: 'Component status is not available here.', refresh: () => {} };

function field(record: object, key: string): unknown {
  return key in record ? (record as Record<string, unknown>)[key] : undefined;
}
function optionalText(record: object, key: string): string | null {
  const value = field(record, key);
  if (value === undefined || value === null) return null;
  if (typeof value !== 'string') throw new Error(`Invalid runtime component ${key}`);
  return value;
}
export function parseRuntime(body: unknown): InstanceRuntime {
  if (!body || typeof body !== 'object' || field(body, 'success') !== true) throw new Error('The runtime status request did not succeed');
  const data = field(body, 'data');
  if (!data || typeof data !== 'object') throw new Error('Invalid runtime status response');
  const running = field(data, 'running'), converged = field(data, 'converged'), components = field(data, 'components');
  if (typeof running !== 'boolean' || typeof converged !== 'boolean' || !Array.isArray(components)) throw new Error('Invalid runtime status response');
  return {
    running, converged,
    components: components.map((component: unknown) => {
      if (!component || typeof component !== 'object') throw new Error('Invalid runtime component');
      const name = field(component, 'name');
      if (typeof name !== 'string' || !name) throw new Error('Invalid runtime component name');
      return { name, role: optionalText(component, 'role'), status: optionalText(component, 'status'), error: optionalText(component, 'errorMessage') };
    }),
  };
}

export function lifecycleTone(component: RuntimeComponent, stale = false): StatusTone {
  if (stale) return 'warning';
  if (component.error || component.status === 'Error' || component.status === 'Stopped') return 'danger';
  return component.status === 'Running' ? 'good' : 'warning';
}

export function runtimeSummary(view: RuntimeView): { kind: string; note: string; detail: string } {
  const runtime = view.data;
  if (!runtime || view.error || !runtime.components.length) return { kind: 'unknown', note: 'Unknown', detail: 'Current component status is unavailable.' };
  if (runtime.components.some(component => lifecycleTone(component) === 'danger')) {
    return { kind: 'issue', note: 'Issue', detail: 'A component needs attention. Open system status for details.' };
  }
  const states = runtime.components.map(component => component.status);
  if (states.some(state => state === null || !['Running', 'Added', 'Starting', 'Reconfiguring', 'Stopping'].includes(state))) {
    return { kind: 'unknown', note: 'Unknown', detail: 'Some components have not reported a running state.' };
  }
  if (states.some(state => state === 'Added' || state === 'Starting')) return { kind: 'starting', note: 'Starting', detail: 'Some components are starting.' };
  if (states.some(state => state !== 'Running') || !runtime.converged) {
    return { kind: 'starting', note: 'Working', detail: 'The runtime is applying a change to its components.' };
  }
  if (!runtime.running) return { kind: 'unknown', note: 'Unknown', detail: 'The runtime does not report this instance as running.' };
  return { kind: 'reported', note: '', detail: `${runtime.components.length} components are running. This is not GPU or replica health.` };
}

// Polls the runtime listing while the page is visible. A failed request keeps the last listing and says why.
export function useInstanceRuntime(): RuntimeView {
  const [state, setState] = useState<Omit<RuntimeView, 'refresh'>>({ data: null, loading: true, error: null });
  const [request, setRequest] = useState(0);
  const refresh = useCallback(() => setRequest(count => count + 1), []);
  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined, active = true, busy = false;
    const poll = async () => {
      if (busy || document.visibilityState === 'hidden') return;
      busy = true;
      clearTimeout(timer);
      try {
        const response = await fetch(runtimePath, { cache: 'no-store', credentials: 'same-origin', signal: controller.signal });
        if (!response.ok) throw new Error(`Component status is unavailable (${response.status})`);
        const data = parseRuntime(await response.json());
        if (active) setState({ data, loading: false, error: null });
      } catch (failure) {
        if (active) setState(previous => ({ data: previous.data, loading: false, error: failure instanceof Error ? failure.message : String(failure) }));
      }
      busy = false;
      if (active) timer = setTimeout(() => { void poll(); }, runtimePollMs);
    };
    const resume = () => { void poll(); };
    document.addEventListener('visibilitychange', resume);
    void poll();
    return () => {
      active = false;
      controller.abort();
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', resume);
    };
  }, [request]);
  return { ...state, refresh };
}
