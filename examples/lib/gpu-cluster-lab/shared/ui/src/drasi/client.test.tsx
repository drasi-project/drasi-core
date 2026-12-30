// @vitest-environment jsdom
// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
//
// The lab's client against its contracts: the reaction's event stream, each output's snapshot
// and the lab's /graph. The provider tests follow "graph row state through the real provider,
// client and stream" in dev-tools/react/test/graphRows.test.tsx of the Drasi Server repository.

import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DrasiError, type EventSourceLike, type ResultRow } from '@drasi/ui-core';
import { useDrasiClient, useDrasiQuery, type UseDrasiQueryResult } from '@drasi/react/react';
import { graphRowKey } from './graph';
import { LabDrasiProvider } from './LabDrasiProvider';
import { checkGraphReadiness, type LabOutput } from './readiness';
import type { LabGraph } from '../labGraph';

class FakeEventSource implements EventSourceLike {
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent<string>) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  closed = false;
  constructor(readonly url: string) {}
  addEventListener(): void {}
  close(): void { this.closed = true; }
  open(): void { this.onopen?.(new Event('open')); }
  fail(): void { this.onerror?.(new Event('error')); }
  message(data: unknown): void { this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(data) })); }
}

const origin = 'http://gpu.example';
const outputs: readonly LabOutput[] = [{ id: 'ui-gpus', component: 'ui-gpus', port: 'out' }];
const endpoint = `${origin}/events/gpu-demo`;
const snapshotUrl = (id: string) => `${origin}/snapshot/${encodeURIComponent(id)}`;
const graphUrl = `${origin}/graph`;
const reconnect = { maxReconnectAttempts: 2, initialReconnectDelayMs: 10, maxReconnectDelayMs: 20 };

const id = (key: string) => ({ namespace: 'db', id: key });
const add = (key: string, after: ResultRow) => ({ operation: 'ADD', identity: id(key), after });
const component = (name: string, role: string, kind: string | null, state = 'Running') => ({ name, role, kind, state, problem: null });
const graph = (overrides: { reaction?: string; producer?: string; running?: boolean } = {}) => ({
  running: overrides.running ?? true, settled: true,
  components: [
    component('postgres', 'source', 'drasi.source/postgres'),
    component('ui-gpus', 'continuousModel', 'drasi.continuous-model/query', overrides.producer),
    component('gpu-demo-ui', 'reaction', 'drasi.reaction/sse', overrides.reaction),
  ],
});
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const snapshotResponse = (...changes: unknown[]) => new Response(JSON.stringify(changes), {
  headers: { 'Content-Type': 'application/json', 'x-drasi-output-epoch': '1', 'x-drasi-output-position': '7' },
});

let root: Root;
let sources: FakeEventSource[];
let graphAnswer: () => Response;
let snapshotAnswer: () => Response;
let fetch: ReturnType<typeof vi.fn<typeof globalThis.fetch>>;
let observed: UseDrasiQueryResult<ResultRow> | undefined;
let connection: ReturnType<typeof useDrasiClient> | undefined;
const factory = (url: string) => { const source = new FakeEventSource(url); sources.push(source); return source; };
const source = () => sources[sources.length - 1];
const calls = (url: string) => fetch.mock.calls.filter(([input]) => String(input) === url).length;
const flush = () => act(async () => { await vi.advanceTimersByTimeAsync(0); });

function Probe() {
  observed = useDrasiQuery<ResultRow>('ui-gpus', { getKey: graphRowKey, transform: row => ({ ...row }) });
  connection = useDrasiClient();
  return null;
}
async function mount() {
  await act(async () => root.render(<LabDrasiProvider outputs={outputs} reactionId="gpu-demo-ui" endpoint={endpoint}
    snapshotUrl={snapshotUrl} graphUrl={graphUrl} fetch={fetch} eventSourceFactory={factory} reconnect={reconnect}>
    <Probe/></LabDrasiProvider>));
  await flush();
}
const emit = (changes: unknown[]) =>
  act(() => source().message({ output: { alias: 'ui-gpus', component: 'ui-gpus', port: 'out' }, sequence: 1, publishedAt: 1, changes }));

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  sources = [];
  observed = undefined;
  connection = undefined;
  graphAnswer = () => json(graph());
  snapshotAnswer = () => snapshotResponse(add('a', { gpu_id: 'a', colour: 'red' }), add('b', { gpu_id: 'b', colour: 'red' }));
  fetch = vi.fn<typeof globalThis.fetch>(async input => {
    const url = String(input);
    if (url === graphUrl) return graphAnswer();
    if (url.startsWith(`${origin}/snapshot/`)) return snapshotAnswer();
    return new Response('not found', { status: 404 });
  });
  root = createRoot(document.body.appendChild(document.createElement('div')));
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.useRealTimers();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

describe('the lab client through its provider', () => {
  it('checks /graph, opens the stream, reads the snapshot and applies patches, null values and identity deletes', async () => {
    await mount();
    expect(fetch).toHaveBeenCalledWith(graphUrl, expect.objectContaining({ method: 'GET', cache: 'no-store', credentials: 'same-origin' }));
    expect(sources.map(item => item.url)).toEqual([endpoint]);
    expect(connection?.initialized).toBe(false);
    act(() => source().open());
    await flush();
    expect(connection?.initialized).toBe(true);
    expect(fetch).toHaveBeenCalledWith(`${origin}/snapshot/ui-gpus`, expect.objectContaining({ cache: 'no-store', credentials: 'same-origin' }));
    expect(fetch.mock.calls.every(([input]) => !String(input).includes('/api/'))).toBe(true);
    expect(observed?.status).toBe('live');
    expect(observed?.data).toHaveLength(2);

    emit([{ operation: 'PATCH', identity: id('a'), after: { colour: null, nick: 'n' }, removedProperties: ['gpu_id'] }]);
    expect(observed?.data).toEqual([{ colour: null, nick: 'n' }, { gpu_id: 'b', colour: 'red' }]);
    emit([{ operation: 'DELETE', identity: id('b') }]);
    expect(observed?.data).toEqual([{ colour: null, nick: 'n' }]);
    emit([{ operation: 'ADD', identity: id('c'), after: { gpu_id: 'c' } }, { operation: 'REPLACE', identity: id('a'), after: { gpu_id: 'a' } }]);
    expect(observed?.data).toEqual([{ gpu_id: 'a' }, { gpu_id: 'c' }]);
    act(() => source().message({ type: 'heartbeat', ts: 5 }));
    expect(observed?.data).toHaveLength(2);
  });

  it('reads a fresh snapshot when a patch has no base', async () => {
    snapshotAnswer = () => snapshotResponse(add('a', { gpu_id: 'a' }));
    await mount();
    act(() => source().open());
    await flush();
    expect(calls(snapshotUrl('ui-gpus'))).toBe(1);
    snapshotAnswer = () => snapshotResponse(add('a', { gpu_id: 'a' }), add('z', { gpu_id: 'z' }));
    emit([{ operation: 'PATCH', identity: id('missing'), after: { gpu_id: 'x' }, removedProperties: [] }]);
    expect(observed?.status).toBe('resynchronizing');
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    expect(calls(snapshotUrl('ui-gpus'))).toBe(2);
    expect(observed?.data).toEqual([{ gpu_id: 'a' }, { gpu_id: 'z' }]);
    expect(observed?.status).toBe('live');
  });

  it('reports an absent snapshot capability explicitly instead of an empty table', async () => {
    snapshotAnswer = () => new Response('no provider', { status: 501 });
    await mount();
    act(() => source().open());
    await flush();
    expect(observed?.status).toBe('terminal-error');
    expect(observed?.error?.code).toBe('RESOURCE_UNAVAILABLE');
    expect(observed?.data).toBeNull();
  });

  it('reports an output the reaction does not serve from its snapshot request', async () => {
    snapshotAnswer = () => new Response('Unknown output', { status: 404 });
    await mount();
    act(() => source().open());
    await flush();
    expect(observed?.status).toBe('terminal-error');
    expect(observed?.error).toMatchObject({ code: 'INCOMPATIBLE_RESOURCE', resourceId: 'ui-gpus', status: 404 });
  });

  it('waits while the reaction is starting and opens the stream once /graph lists it running', async () => {
    graphAnswer = () => json(graph({ reaction: 'Starting' }));
    await mount();
    expect(sources).toHaveLength(0);
    expect(connection?.error).toBeNull();
    graphAnswer = () => json(graph());
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    expect(sources).toHaveLength(1);
    act(() => source().open());
    await flush();
    expect(connection?.initialized).toBe(true);
    expect(observed?.status).toBe('live');
  });

  it('checks /graph after a stream failure and reports a stopped producer, then retries with a new client', async () => {
    await mount();
    act(() => source().open());
    await flush();
    graphAnswer = () => json(graph({ producer: 'Stopped' }));
    act(() => source().fail());
    await flush();
    expect(source().closed).toBe(true);
    expect(connection?.error).toMatchObject({ code: 'RESOURCE_STOPPED', resourceId: 'ui-gpus' });
    expect(connection?.initialized).toBe(false);
    graphAnswer = () => json(graph());
    await act(async () => connection?.retry());
    await flush();
    expect(sources).toHaveLength(2);
    act(() => source().open());
    await flush();
    expect(connection?.error).toBeNull();
    expect(connection?.initialized).toBe(true);
  });

  it('reports a /graph that cannot be read', async () => {
    graphAnswer = () => json({ success: true, data: graph() });
    await mount();
    expect(connection?.error).toMatchObject({ code: 'INVALID_PAYLOAD' });
    expect(sources).toHaveLength(0);
  });

  it('retries an unavailable /graph, then reports it', async () => {
    graphAnswer = () => new Response('down', { status: 503 });
    await mount();
    expect(connection?.error).toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    expect(calls(graphUrl)).toBe(3);
    expect(connection?.error).toMatchObject({ code: 'SERVER_UNAVAILABLE', status: 503 });
  });
});

describe('readiness from /graph', () => {
  const read = (body: ReturnType<typeof graph>) => () => checkGraphReadiness(body as LabGraph, outputs, 'gpu-demo-ui');
  const without = (name: string) => ({ ...graph(), components: graph().components.filter(item => item.name !== name) });
  const changed = (name: string, change: object) =>
    ({ ...graph(), components: graph().components.map(item => item.name === name ? { ...item, ...change } : item) });

  it('accepts a running instance whose reaction and producers run', () => {
    expect(read(graph())).not.toThrow();
  });

  it.each([
    ['the instance is not running', graph({ running: false }), 'RESOURCE_UNAVAILABLE', undefined],
    ['the reaction is not listed', without('gpu-demo-ui'), 'REACTION_NOT_FOUND', 'gpu-demo-ui'],
    ['the reaction is not an SSE reaction', changed('gpu-demo-ui', { kind: 'drasi.reaction/http' }), 'INCOMPATIBLE_RESOURCE', 'gpu-demo-ui'],
    ['the reaction has another role', changed('gpu-demo-ui', { role: 'source' }), 'INCOMPATIBLE_RESOURCE', 'gpu-demo-ui'],
    ['the reaction is pending', graph({ reaction: 'Pending' }), 'RESOURCE_STARTING', 'gpu-demo-ui'],
    ['the reaction is paused for a change', graph({ reaction: 'Quiesced' }), 'RESOURCE_STARTING', 'gpu-demo-ui'],
    ['the reaction is stopped', graph({ reaction: 'Stopped' }), 'RESOURCE_STOPPED', 'gpu-demo-ui'],
    ['the reaction failed', graph({ reaction: 'Failed' }), 'RESOURCE_UNAVAILABLE', 'gpu-demo-ui'],
    ['the producer is not listed', without('ui-gpus'), 'QUERY_NOT_FOUND', 'ui-gpus'],
    ['the producer is a reaction', changed('ui-gpus', { role: 'reaction' }), 'INCOMPATIBLE_RESOURCE', 'ui-gpus'],
    ['the producer is blocked', graph({ producer: 'Blocked' }), 'RESOURCE_STARTING', 'ui-gpus'],
    ['the producer failed to be created', graph({ producer: 'CreationFailed' }), 'RESOURCE_UNAVAILABLE', 'ui-gpus'],
    ['the producer is in an unknown state', graph({ producer: 'FutureState' }), 'RESOURCE_UNAVAILABLE', 'ui-gpus'],
  ])('refuses when %s', (_, body, code, resourceId) => {
    let failure: unknown;
    try { read(body)(); } catch (error) { failure = error; }
    expect(failure).toBeInstanceOf(DrasiError);
    expect(failure).toMatchObject({ code, resourceId });
  });

  it('accepts a source as an output', () => {
    const sourceOutput: LabOutput[] = [{ id: 'db', component: 'postgres', port: 'out' }];
    expect(() => checkGraphReadiness(graph() as LabGraph, sourceOutput, 'gpu-demo-ui')).not.toThrow();
  });
});
