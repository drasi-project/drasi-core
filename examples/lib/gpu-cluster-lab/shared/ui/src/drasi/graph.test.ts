// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
//
// Ported from dev-tools/react/test/graphRows.test.tsx of the Drasi Server repository ("standard graph changes from any
// producer"). Rows are accumulated by @drasi/ui-core's accumulateResult after GraphRows reads them.

import { describe, expect, it } from 'vitest';
import { DrasiError, accumulateResult, readAdaptedResults, type QueryDelta, type ResultRow } from '@drasi/ui-core';
import {
  GraphRows, applyGraphChange, elementKey, graphRow, graphRowIdentity, graphRowKey, graphStreamAdapter,
  readGraphChange, readGraphFrame, readGraphSnapshot, readGraphSnapshotResponse,
} from './graph';

const id = (key: string, namespace = 'db') => ({ namespace, id: key });
const add = (key: string, after: ResultRow, namespace = 'db') =>
  ({ operation: 'ADD', identity: id(key, namespace), after });
const context = { receivedAt: 1 };
const out = (alias: string) => ({ alias, component: alias, port: 'out' });
const delta = (changes: unknown[], alias = 'db'): QueryDelta => {
  const results = readAdaptedResults(graphStreamAdapter({ output: out(alias), sequence: 1, publishedAt: 1, changes }, context), context);
  return results[0];
};
// The state GraphRows keeps for `rows`, then the rows drasi-ui accumulates from the changes.
const apply = (rows: ResultRow[], changes: unknown[]) => {
  const state = new GraphRows();
  state.read({ kind: 'snapshot', queryId: 'db', rows, receivedAt: 0 });
  return accumulateResult(rows, state.read(delta(changes)), graphRowKey);
};
const snapshot = (...changes: unknown[]) => readGraphSnapshot(changes);

describe('standard graph changes from any producer', () => {
  it('validates the real operation, identity and only the images a record carries', () => {
    expect(readGraphChange(add('a', { name: 'one' }))).toEqual({
      kind: 'graph-add', identity: id('a'), after: { name: 'one' },
    });
    expect(readGraphChange({ operation: 'REPLACE', identity: id('a'), after: { n: 1 }, before: { n: 0 } }))
      .toEqual({ kind: 'graph-replace', identity: id('a'), after: { n: 1 }, before: { n: 0 } });
    // An absent before image is unknown: the key is missing, not null.
    expect(readGraphChange({ operation: 'REPLACE', identity: id('a'), after: {} })).not.toHaveProperty('before');
    expect(readGraphChange({
      operation: 'PATCH', identity: id('a'), after: { nick: null }, removedProperties: ['colour'],
    })).toEqual({ kind: 'graph-patch', identity: id('a'), set: { nick: null }, removed: ['colour'] });
    expect(readGraphChange({ operation: 'DELETE', identity: id('a') }))
      .toEqual({ kind: 'graph-delete', identity: id('a') });

    for (const bad of [
      null, [], { operation: 'ADD', identity: id('a') },
      { operation: 'ADD', identity: { namespace: '', id: 'a' }, after: {} },
      { operation: 'ADD', identity: { namespace: 'db' }, after: {} },
      { operation: 'ADD', identity: id('a'), after: null },
      { operation: 'ADD', identity: id('a'), after: {}, removedProperties: [] },
      { operation: 'REPLACE', identity: id('a'), after: {}, before: null },
      { operation: 'PATCH', identity: id('a'), after: {} },
      { operation: 'PATCH', identity: id('a'), after: { x: 1 }, removedProperties: ['x'] },
      { operation: 'PATCH', identity: id('a'), after: {}, removedProperties: [1] },
      { operation: 'DELETE', identity: id('a'), after: {} },
      { operation: 'UPSERT', identity: id('a'), after: {} },
      { operation: 'ADD', identity: id('a'), after: {}, row_signature: 3 },
    ]) {
      expect(() => readGraphChange(bad), JSON.stringify(bad)).toThrow(DrasiError);
    }
  });

  it('keys rows by canonical identity: equal values stay separate and the pair is unambiguous', () => {
    const rows = apply([], [
      add('a', { v: 1 }), add('b', { v: 1 }), add('a', { v: 1 }, 'other'),
      add('c', { v: 1 }, 'ab'), add('bc', { v: 1 }, 'a'),
    ]);
    expect(rows).toHaveLength(5);
    expect(new Set(rows.map(graphRowKey)).size).toBe(5);
    expect(elementKey(id('bc', 'a'))).not.toBe(elementKey(id('c', 'ab')));
    expect(graphRowIdentity(rows[0])).toEqual(id('a'));
    expect(() => graphRowKey({ v: 1 })).toThrow(DrasiError);
  });

  it('add and replace need no base; replace drops absent properties; repeats are idempotent', () => {
    let rows = apply([], [add('a', { x: 1, y: 2 })]);
    expect(apply(rows, [add('a', { x: 1, y: 2 })])).toEqual([{ x: 1, y: 2 }]);
    rows = apply(rows, [{ operation: 'REPLACE', identity: id('a'), after: { x: 5 } }]);
    expect(rows).toEqual([{ x: 5 }]);
    // Replace with no base row is a complete element, so it creates it.
    expect(apply([], [{ operation: 'REPLACE', identity: id('z'), after: { x: 9 } }])).toEqual([{ x: 9 }]);
  });

  it('a patch sets, removes and keeps explicit null apart from a removed property', () => {
    const base = apply([], [add('a', { name: 'one', colour: 'red', age: 4, nick: 'n' })]);
    const next = apply(base, [{
      operation: 'PATCH', identity: id('a'), after: { name: 'two', age: null }, removedProperties: ['colour', 'ghost'],
    }]);
    expect(next).toEqual([{ name: 'two', age: null, nick: 'n' }]);
    expect(next[0]).toHaveProperty('age', null);
    expect(next[0]).not.toHaveProperty('colour');
    expect(graphRowIdentity(next[0])).toEqual(id('a'));
    // The input state was not mutated.
    expect(base).toEqual([{ name: 'one', colour: 'red', age: 4, nick: 'n' }]);
  });

  it('a patch without its base is a retryable resynchronizing error that leaves state untouched', () => {
    const base = apply([], [add('a', { v: 1 })]);
    const run = () => apply(base, [{ operation: 'PATCH', identity: id('b'), after: { v: 2 }, removedProperties: [] }]);
    expect(run).toThrow(expect.objectContaining({ code: 'SNAPSHOT_OVERLAP', retryable: true }));
    expect(base).toEqual([{ v: 1 }]);
    const rows = new Map<string, ResultRow>();
    expect(() => applyGraphChange(rows, { kind: 'graph-patch', identity: id('x'), set: {}, removed: [] }))
      .toThrow(DrasiError);
    // A failed batch leaves the subscription's row state as it was.
    const state = new GraphRows();
    state.read({ kind: 'snapshot', queryId: 'db', rows: base, receivedAt: 0 });
    expect(() => state.read(delta([{ operation: 'DELETE', identity: id('a') },
      { operation: 'PATCH', identity: id('b'), after: {}, removedProperties: [] }]))).toThrow(DrasiError);
    const after = state.read(delta([{ operation: 'PATCH', identity: id('a'), after: { w: 2 }, removedProperties: [] }]));
    expect(accumulateResult(base, after, graphRowKey)).toEqual([{ v: 1, w: 2 }]);
  });

  it('applies an identity-only delete to existing state; a delete of an absent element is a no-op', () => {
    const base = apply([], [add('a', { v: 1 }), add('b', { v: 1 })]);
    const next = apply(base, [{ operation: 'DELETE', identity: id('a') }]);
    expect(next).toEqual([{ v: 1 }]);
    expect(graphRowIdentity(next[0])).toEqual(id('b'));
    expect(apply(next, [{ operation: 'DELETE', identity: id('gone') }])).toEqual(next);
    expect(apply(base, [{ operation: 'DELETE', identity: id('a'), before: { v: 1 } }])).toHaveLength(1);
  });

  it('reads a snapshot of ADD changes with identities and rejects anything else', () => {
    const rows = snapshot(add('a', { v: 1 }), add('b', { v: 2 }));
    expect(rows.map(graphRowIdentity)).toEqual([id('a'), id('b')]);
    expect(() => readGraphSnapshot({})).toThrow(DrasiError);
    expect(() => readGraphSnapshot([{ v: 1 }])).toThrow(DrasiError);
    expect(() => readGraphSnapshot([{ operation: 'DELETE', identity: id('a') }])).toThrow(DrasiError);
    expect(() => readGraphSnapshot([add('a', {}), add('a', {})])).toThrow(DrasiError);
    // A snapshot then a patch uses the snapshot's identity as its base.
    expect(accumulateResult([], { kind: 'snapshot', queryId: 'db', rows, receivedAt: 0 }, graphRowKey)).toHaveLength(2);
    expect(apply(rows, [{ operation: 'PATCH', identity: id('b'), after: { w: 3 }, removedProperties: ['v'] }])[1])
      .toEqual({ w: 3 });
  });

  it('maps a frame to a delta keyed by its output alias and rejects query-shaped frames', () => {
    const frame = readGraphFrame({
      output: { alias: 'db', component: 'facilities-db', port: 'errors' },
      sequence: 4, publishedAt: 12, changes: [add('a', { v: 1 })],
    }, context);
    expect(frame).toMatchObject({ outputId: 'db', sourceTimestamp: 12 });
    expect(delta([add('a', { v: 1 })])).toMatchObject({ kind: 'delta', queryId: 'db', sourceTimestamp: 1 });
    expect(readGraphFrame({ type: 'heartbeat', ts: 5 }, context)).toBeNull();
    expect(graphStreamAdapter({ type: 'heartbeat', ts: 5 }, context)).toEqual([]);
    const valid = { output: out('db'), sequence: 1, publishedAt: 1, changes: [] };
    for (const bad of [
      null, { producer: 'db', results: [], timestamp: 1 },
      { queryId: 'db', sequence: 1, publishedAt: 1, changes: [] },
      { ...valid, queryId: 'db' },
      { ...valid, producer: 'db' },
      { ...valid, timestamp: 1 },
      { output: out('db'), sequence: 1, changes: [] },
      { ...valid, sequence: 1.5 },
      { ...valid, publishedAt: -1 },
      { ...valid, changes: [{ type: 'ADD', data: {} }] },
      { ...valid, output: { alias: 'db', component: 'db' } },
      { ...valid, output: { ...out('db'), extra: 1 } },
      { ...valid, output: out('') },
      { type: 'heartbeat', ts: 5, output: undefined, extra: 1 },
    ]) {
      expect(() => graphStreamAdapter(bad, context), JSON.stringify(bad)).toThrow(DrasiError);
    }
  });

  it('reads back only the graph changes the stream adapter carries', () => {
    const state = new GraphRows();
    for (const change of [{ kind: 'upsert', after: { v: 1 } }, { kind: 'delete', before: { graphChange: {} } },
      { kind: 'upsert', after: { graphChange: { kind: 'upsert' } } }] as const) {
      expect(() => state.read({ kind: 'delta', queryId: 'db', receivedAt: 1, changes: [change] })).toThrow(DrasiError);
    }
  });

  it('classifies a snapshot endpoint response, naming an absent read capability', async () => {
    const status = (code: number) => readGraphSnapshotResponse(new Response('x', { status: code }), {});
    await expect(status(501)).rejects.toMatchObject({ code: 'RESOURCE_UNAVAILABLE', status: 501, retryable: false });
    await expect(status(404)).rejects.toMatchObject({ code: 'INCOMPATIBLE_RESOURCE' });
    await expect(status(503)).rejects.toMatchObject({ code: 'SERVER_UNAVAILABLE' });
    await expect(status(401)).rejects.toMatchObject({ code: 'UNAUTHENTICATED' });
    await expect(status(403)).rejects.toMatchObject({ code: 'FORBIDDEN' });
    await expect(readGraphSnapshotResponse(new Response('not json'), {})).rejects.toMatchObject({ code: 'INVALID_PAYLOAD' });
    await expect(readGraphSnapshotResponse(new Response('[]'), {})).resolves.toEqual([]);
  });

  it('exposes row identity for rows the application built', () => {
    const row = graphRow(id('x'), { v: 1 });
    expect(graphRowIdentity(row)).toEqual(id('x'));
    expect(row).toEqual({ v: 1 });
  });
});
