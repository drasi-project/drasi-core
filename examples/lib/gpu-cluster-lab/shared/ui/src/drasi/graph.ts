// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
//
// Copied from dev-tools/react/src/client/graph.ts of the Drasi Server repository and adapted to the
// result types of @drasi/ui-core, which carry only upsert, update and delete.

import { DrasiError, type DrasiErrorDetails, type QueryResult, type ResultAdapter, type ResultAdapterContext,
  type ResultChange, type ResultRow, type RowKey } from '@drasi/ui-core';

/*
 * Standard graph changes from an SSE reaction, from any producer (a source or a
 * continuous model, a Continuous Query among them). Each change states its real
 * operation, its canonical element identity and only the images the record
 * carries. The row state that applies them lives here, in the browser; the
 * reaction keeps none.
 */

/** The canonical identity of a graph element. */
export type ElementIdentity = { readonly namespace: string; readonly id: string };

/** One validated graph change. `before` is present only when the record carries it. */
export type GraphChange =
  | { readonly kind: 'graph-add'; readonly identity: ElementIdentity; readonly after: ResultRow }
  | { readonly kind: 'graph-replace'; readonly identity: ElementIdentity; readonly after: ResultRow; readonly before?: ResultRow }
  | { readonly kind: 'graph-patch'; readonly identity: ElementIdentity; readonly set: ResultRow;
      readonly removed: readonly string[]; readonly before?: ResultRow }
  | { readonly kind: 'graph-delete'; readonly identity: ElementIdentity; readonly before?: ResultRow };

/** The changes of one frame, keyed by the output's alias. */
export type GraphFrame = { readonly outputId: string; readonly changes: GraphChange[]; readonly sourceTimestamp: number };

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isIdentifier(value: unknown): value is string {
  return typeof value === 'string' && value.trim() !== '' && value !== '.' && value !== '..';
}

const identities = new WeakMap<object, ElementIdentity>();

function invalid(details: DrasiErrorDetails): never {
  throw new DrasiError('INVALID_PAYLOAD', details);
}

/** Unambiguous map key for a canonical identity. The pair is never hashed or truncated. */
export function elementKey(identity: ElementIdentity): string {
  return `${identity.namespace.length}:${identity.namespace}${identity.id}`;
}

/** A row that remembers the canonical identity of the element it was built from. */
export function graphRow(identity: ElementIdentity, properties: ResultRow): ResultRow {
  const row = { ...properties };
  identities.set(row, { namespace: identity.namespace, id: identity.id });
  return row;
}

/** The canonical identity of a row built by this module, if any. */
export function graphRowIdentity(row: Readonly<ResultRow>): ElementIdentity | undefined {
  return identities.get(row);
}

/**
 * Use as `getKey` for rows from a graph producer: the canonical identity itself.
 * Rows that were not built from a graph change have no identity and are rejected.
 */
export const graphRowKey: RowKey = row => {
  const identity = identities.get(row);
  if (!identity) throw new DrasiError('INVALID_ROW_KEY');
  return elementKey(identity);
};

function identityOf(value: unknown, details: DrasiErrorDetails): ElementIdentity {
  if (!isRecord(value) || typeof value.namespace !== 'string' || typeof value.id !== 'string' ||
      value.namespace.length === 0 || value.id.length === 0) {
    return invalid(details);
  }
  return { namespace: value.namespace, id: value.id };
}

function properties(value: unknown, details: DrasiErrorDetails): ResultRow {
  // A property value may be null; the image itself is an object, never null.
  if (!isRecord(value)) return invalid(details);
  return value;
}

/**
 * Validate one wire change. `before` and `after` are present only when the
 * record carries them: a present `null` image is malformed, an absent one is
 * unknown. A property whose value is `null` stays `null`.
 */
export function readGraphChange(value: unknown, details: DrasiErrorDetails = {}): GraphChange {
  if (!isRecord(value)) return invalid(details);
  const identity = identityOf(value.identity, details);
  const optional = (name: 'before' | 'after') =>
    name in value ? properties(value[name], details) : undefined;
  const known = ['operation', 'identity', 'element', 'before', 'after', 'removedProperties', 'effectiveFrom'];
  if (Object.keys(value).some(key => !known.includes(key))) return invalid(details);
  const removed = value.removedProperties;
  const before = optional('before');
  const after = optional('after');
  switch (value.operation) {
    case 'ADD':
      if (!after || removed !== undefined) return invalid(details);
      return { kind: 'graph-add', identity, after };
    case 'REPLACE':
      if (!after || removed !== undefined) return invalid(details);
      return { kind: 'graph-replace', identity, after, ...(before ? { before } : {}) };
    case 'PATCH': {
      if (!after || !Array.isArray(removed) || removed.some(name => typeof name !== 'string')) {
        return invalid(details);
      }
      const names = removed as string[];
      if (names.some(name => name in after)) return invalid(details);
      return { kind: 'graph-patch', identity, set: after, removed: names, ...(before ? { before } : {}) };
    }
    case 'DELETE':
      if (after || removed !== undefined) return invalid(details);
      return { kind: 'graph-delete', identity, ...(before ? { before } : {}) };
    default:
      return invalid(details);
  }
}

/**
 * Apply one change to identity-keyed row state.
 *
 * Add and replace state the complete element, so they need no base row and
 * repeating one is idempotent. A patch needs its base: without it the state has
 * diverged, which is a retryable error that makes the subscription read a fresh
 * snapshot. A deletion of an absent element is a no-op. A patch keeps an
 * explicit `null` apart from a removed property.
 */
export function applyGraphChange(
  rows: Map<string, ResultRow>,
  change: GraphChange,
  details: DrasiErrorDetails = {},
): void {
  const key = elementKey(change.identity);
  switch (change.kind) {
    case 'graph-add':
    case 'graph-replace':
      rows.set(key, graphRow(change.identity, change.after));
      return;
    case 'graph-patch': {
      const base = rows.get(key);
      // drasi-ui has no code for a missing base row. SNAPSHOT_OVERLAP is retryable and
      // makes the subscription read a fresh snapshot, which is the recovery a patch without its base needs.
      if (!base) throw new DrasiError('SNAPSHOT_OVERLAP', details);
      const next: ResultRow = { ...base, ...change.set };
      for (const name of change.removed) delete next[name];
      rows.set(key, graphRow(change.identity, next));
      return;
    }
    case 'graph-delete':
      rows.delete(key);
      return;
  }
}

/** Rows of a graph snapshot: an array of `ADD` changes, each with its canonical identity. */
export function readGraphSnapshot(value: unknown, details: DrasiErrorDetails = {}): ResultRow[] {
  if (!Array.isArray(value)) return invalid(details);
  const seen = new Set<string>();
  return value.map(item => {
    const change = readGraphChange(item, details);
    if (change.kind !== 'graph-add') return invalid(details);
    const key = elementKey(change.identity);
    if (seen.has(key)) return invalid(details);
    seen.add(key);
    return graphRow(change.identity, change.after);
  });
}

function timestamp(value: unknown, details: DrasiErrorDetails): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) return invalid(details);
  return value;
}

/**
 * The SSE reaction's default frame:
 * `{output: {alias, component, port}, sequence, publishedAt, changes}`.
 * `output` is the real component output port that produced the data; its
 * `alias` is the reaction's route name and the key a subscription uses. `publishedAt`
 * is the reaction's own publication time in milliseconds, not an event time. A
 * heartbeat is `{type:'heartbeat', ts}` and gives null. Any other shape,
 * including a frame that names a query or producer, is invalid.
 */
export function readGraphFrame(payload: unknown, context: ResultAdapterContext): GraphFrame | null {
  if (!isRecord(payload)) return invalid(context);
  if (payload.type === 'heartbeat' && payload.output === undefined) {
    if (Object.keys(payload).some(key => key !== 'type' && key !== 'ts')) return invalid(context);
    timestamp(payload.ts, context);
    return null;
  }
  const output = payload.output;
  if (!isRecord(output) || !isIdentifier(output.alias) || !isIdentifier(output.component) ||
      !isIdentifier(output.port) || Object.keys(output).length !== 3) {
    return invalid(context);
  }
  const details: DrasiErrorDetails = { instanceId: context.instanceId, resourceKind: 'query', resourceId: output.alias };
  const keys = Object.keys(payload);
  if (keys.some(key => !['output', 'sequence', 'publishedAt', 'changes'].includes(key)) ||
      !Array.isArray(payload.changes) || !Number.isSafeInteger(payload.sequence)) {
    return invalid(details);
  }
  return {
    outputId: output.alias,
    changes: payload.changes.map(change => readGraphChange(change, details)),
    sourceTimestamp: timestamp(payload.publishedAt, details),
  };
}

// drasi-ui's stream passes on only upsert, update and delete changes. Each graph change
// travels as an upsert whose row holds the change under this field; GraphRows reads it back.
const CARRIED = 'graphChange';

/** The stream adapter for drasi-ui's SSEClient: each frame becomes one delta of carried graph changes. */
export const graphStreamAdapter: ResultAdapter = (payload, context) => {
  const frame = readGraphFrame(payload, context);
  if (!frame) return [];
  return [{
    kind: 'delta', queryId: frame.outputId, receivedAt: context.receivedAt, sourceTimestamp: frame.sourceTimestamp,
    changes: frame.changes.map(change => ({ kind: 'upsert', after: { [CARRIED]: change } })),
  }];
};

function carried(change: ResultChange, details: DrasiErrorDetails): GraphChange {
  const value = change.kind === 'upsert' && isRecord(change.after) ? change.after[CARRIED] : undefined;
  if (!isRecord(value) || typeof value.kind !== 'string' || !value.kind.startsWith('graph-')) return invalid(details);
  return value as GraphChange;
}

/**
 * The row state of one subscription. It reads each result from the stream and
 * gives the result drasi-ui accumulates: a snapshot as it is, and each graph
 * change as an upsert of the whole row or a delete keyed by identity.
 */
export class GraphRows {
  private rows = new Map<string, ResultRow>();

  constructor(private readonly details: DrasiErrorDetails = {}) {}

  read(result: QueryResult): QueryResult {
    if (result.kind === 'snapshot') {
      this.rows = new Map(result.rows.map(row => [graphRowKey(row), row]));
      return result;
    }
    // The batch applies to a copy, so a failed change leaves the state as it was.
    const next = new Map(this.rows);
    const changes = result.changes.map((item): ResultChange => {
      const change = carried(item, this.details);
      applyGraphChange(next, change, this.details);
      if (change.kind === 'graph-delete') return { kind: 'delete', before: graphRow(change.identity, change.before ?? {}) };
      return { kind: 'upsert', after: next.get(elementKey(change.identity))! };
    });
    this.rows = next;
    return { ...result, changes };
  }
}

/**
 * An SSE reaction's snapshot response. A bare JSON array of `ADD` changes is the
 * only success. drasi-ui has no code for a missing read capability (501), so it
 * is RESOURCE_UNAVAILABLE, which is not retried and never shows as an empty
 * table. An alias outside the reaction's bindings (404) is incompatible.
 */
export async function readGraphSnapshotResponse(response: Response, details: DrasiErrorDetails): Promise<unknown> {
  const errorDetails = { ...details, status: response.status };
  if (!response.ok) {
    if (response.status === 401) throw new DrasiError('UNAUTHENTICATED', errorDetails);
    if (response.status === 403) throw new DrasiError('FORBIDDEN', errorDetails);
    if (response.status === 501) throw new DrasiError('RESOURCE_UNAVAILABLE', errorDetails);
    throw new DrasiError(
      response.status >= 500 || response.status === 408 || response.status === 429
        ? 'SERVER_UNAVAILABLE' : 'INCOMPATIBLE_RESOURCE',
      errorDetails,
    );
  }
  try {
    return await response.json();
  } catch {
    throw new DrasiError('INVALID_PAYLOAD', errorDetails);
  }
}
