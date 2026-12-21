import { useCallback, useEffect, useState } from 'react';
import type { StatusTone } from './labels';
import { graphPath, graphRequest, isStarting, parseGraph, stateClass, type GraphComponent, type LabGraph } from './labGraph';

export const runtimePollMs = 5000;

export type RuntimeView = {
  // The last listing received; null until one arrives.
  data: LabGraph | null;
  loading: boolean;
  // Why the latest request failed. `data`, when present, is then the last listing received.
  error: string | null;
  refresh: () => void;
};
export const unavailableRuntime: RuntimeView = { data: null, loading: false, error: 'Component status is not available here.', refresh: () => {} };

export function lifecycleTone(component: GraphComponent, stale = false): StatusTone {
  if (stale) return 'warning';
  const kind = stateClass(component.state);
  return kind === 'attention' ? 'danger' : kind === 'running' ? 'good' : 'warning';
}

export function runtimeSummary(view: RuntimeView): { kind: string; note: string; detail: string } {
  const runtime = view.data;
  if (!runtime || view.error || !runtime.components.length) return { kind: 'unknown', note: 'Unknown', detail: 'Current component status is unavailable.' };
  const states = runtime.components.map(component => component.state);
  if (states.some(state => stateClass(state) === 'attention')) {
    return { kind: 'issue', note: 'Issue', detail: 'A component needs attention. Open system status for details.' };
  }
  if (states.some(state => stateClass(state) === 'unknown')) {
    return { kind: 'unknown', note: 'Unknown', detail: 'Some components report a state this page does not know.' };
  }
  if (states.some(isStarting)) return { kind: 'starting', note: 'Starting', detail: 'Some components are starting.' };
  if (states.some(state => state !== 'Running') || !runtime.settled) {
    return { kind: 'starting', note: 'Working', detail: 'The runtime is applying a change to its components.' };
  }
  if (!runtime.running) return { kind: 'unknown', note: 'Unknown', detail: 'The runtime does not report this instance as running.' };
  return { kind: 'reported', note: '', detail: `${runtime.components.length} components are running. This is not GPU or replica health.` };
}

// Polls the lab's /graph while the page is visible. A failed request keeps the last listing and says why.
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
        const response = await fetch(graphPath, { ...graphRequest, signal: controller.signal });
        if (!response.ok) throw new Error(`Component status is unavailable (${response.status})`);
        const data = parseGraph(await response.json());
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
