// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
//
// The subscription wiring follows DrasiClient in dev-tools/react/src/client/DrasiClient.ts of the Drasi Server repository;
// the transport, reconciliation and accumulation are drasi-ui's.

import {
  DrasiError, SSEClient, subscribeToQuery,
  type ConnectionStatus, type DrasiErrorDetails, type EventSourceFactory, type QueryClient, type QueryResult,
  type QuerySubscription, type QuerySubscriptionState, type ReconnectOptions, type ResultRow,
} from '@drasi/ui-core';
import { GraphRows, graphStreamAdapter, readGraphSnapshot, readGraphSnapshotResponse } from './graph';
import { checkGraphReadiness, readGraphResponse, type LabOutput } from './readiness';
import { graphRequest } from '../labGraph';

export type LabClientOptions = {
  readonly outputs: readonly LabOutput[];
  readonly reactionId: string;
  /** The SSE reaction's event stream. */
  readonly endpoint: string;
  /** Where each output's snapshot is read: an array of canonical ADD changes. */
  readonly snapshotUrl: (outputId: string) => string;
  /** The lab's /graph endpoint, read before each stream attempt and after a stream failure. */
  readonly graphUrl: string;
  readonly fetch?: typeof globalThis.fetch;
  readonly eventSourceFactory?: EventSourceFactory;
  readonly reconnect?: ReconnectOptions;
  /** Per request, including its body (default 10000 ms). */
  readonly requestTimeoutMs?: number;
};

/**
 * The lab's read-only data client: one event stream for every output, each
 * output's snapshot from the reaction, and readiness from the lab's /graph.
 * It never changes the graph.
 */
export class LabClient implements QueryClient {
  private readonly sse: SSEClient;
  private readonly outputIds: Set<string>;
  private readonly fetcher: typeof globalThis.fetch;
  private readonly timeoutMs: number;
  private readonly subscriptions = new Set<QuerySubscription>();
  private connecting: AbortController | null = null;

  constructor(private readonly options: LabClientOptions) {
    this.outputIds = new Set(options.outputs.map(output => output.id));
    // Late-bound, so a test double installed on globalThis is used.
    this.fetcher = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
    this.timeoutMs = options.requestTimeoutMs ?? 10000;
    this.sse = new SSEClient({
      ...options.reconnect,
      resultAdapter: graphStreamAdapter,
      eventSourceFactory: options.eventSourceFactory,
      credentials: 'same-origin',
      errorDetails: { resourceKind: 'reaction', resourceId: options.reactionId },
      validate: signal => this.checkReadiness(signal),
    });
  }

  /** A GET with a deadline that covers reading the body. */
  private async request<T>(url: string, details: DrasiErrorDetails, signal: AbortSignal | undefined,
    read: (response: Response, details: DrasiErrorDetails) => Promise<T>): Promise<T> {
    const controller = new AbortController();
    const abort = () => controller.abort();
    signal?.addEventListener('abort', abort, { once: true });
    const timer = setTimeout(abort, this.timeoutMs);
    try {
      signal?.throwIfAborted();
      const response = await this.fetcher(url, { ...graphRequest, method: 'GET', redirect: 'error', signal: controller.signal });
      return await read(response, details);
    } catch (error) {
      signal?.throwIfAborted();
      if (error instanceof DrasiError && !controller.signal.aborted) throw error;
      throw new DrasiError('SERVER_UNAVAILABLE', details);
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
    }
  }

  private async checkReadiness(signal: AbortSignal): Promise<void> {
    const { reactionId, outputs, graphUrl } = this.options;
    const graph = await this.request(graphUrl, { resourceKind: 'reaction', resourceId: reactionId }, signal, readGraphResponse);
    checkGraphReadiness(graph, outputs, reactionId);
  }

  private async readSnapshot(outputId: string, signal: AbortSignal): Promise<ResultRow[]> {
    const details: DrasiErrorDetails = { resourceKind: 'query', resourceId: outputId };
    const body = await this.request(this.options.snapshotUrl(outputId), details, signal, readGraphSnapshotResponse);
    return readGraphSnapshot(body, details);
  }

  /** Opens the event stream; resolves when it is open, after the readiness check passed. */
  async initialize(): Promise<void> {
    this.connecting?.abort();
    const controller = new AbortController();
    this.connecting = controller;
    try {
      await this.sse.connect([...this.outputIds], this.options.endpoint, controller.signal);
    } finally {
      if (this.connecting === controller) this.connecting = null;
    }
  }

  subscribe(
    queryId: string,
    callback: (result: QueryResult) => void,
    onError?: (error: DrasiError) => void,
    onStateChange?: (state: QuerySubscriptionState) => void,
  ): QuerySubscription {
    const details: DrasiErrorDetails = { resourceKind: 'query', resourceId: queryId };
    if (!this.outputIds.has(queryId)) {
      const error = new DrasiError('INVALID_CONFIGURATION', details);
      if (!onError) throw error;
      const state: QuerySubscriptionState = { status: 'terminal-error', stale: false, error, errorScope: 'query' };
      onError(error);
      onStateChange?.(state);
      return Object.assign(() => {}, { retry: () => onError(error), getState: () => ({ ...state }) });
    }
    const reconnect = this.options.reconnect;
    const rows = new GraphRows(details);
    const subscription = subscribeToQuery({
      queryId, source: this.sse, details,
      snapshot: signal => this.readSnapshot(queryId, signal),
      maxRetries: reconnect?.maxReconnectAttempts ?? 10,
      retryDelay: reconnect?.initialReconnectDelayMs ?? 1000,
      maxRetryDelay: reconnect?.maxReconnectDelayMs ?? 30000,
      maxPendingChanges: 10000,
      onStop: () => { this.subscriptions.delete(subscription); },
    }, result => callback(rows.read(result)), onError, onStateChange);
    this.subscriptions.add(subscription);
    return subscription;
  }

  getConnectionStatus(): ConnectionStatus {
    return this.sse.getConnectionStatus();
  }

  onConnectionStatusChange(callback: (status: ConnectionStatus) => void): () => void {
    return this.sse.onConnectionStatusChange(callback);
  }

  async disconnect(): Promise<void> {
    this.connecting?.abort();
    this.connecting = null;
    for (const stop of [...this.subscriptions]) stop();
    await this.sse.disconnect();
  }
}
