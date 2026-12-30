// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
//
// Adapted from NativeSseProvider in examples/native-sse-client/index.tsx of the Drasi Server repository.

import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { DrasiError } from '@drasi/ui-core';
import { DrasiClientProvider } from '@drasi/react/react';
import { LabClient, type LabClientOptions } from './client';

type State = { client: LabClient | null; initialized: boolean; error: DrasiError | null };

/**
 * Owns the lab's client: creates it, opens its stream, reports a connection
 * that failed for good, and builds a new client on retry. Pass stable option values.
 */
export function LabDrasiProvider({ children, outputs, reactionId, endpoint, snapshotUrl, graphUrl, fetch, eventSourceFactory,
  reconnect, requestTimeoutMs }: LabClientOptions & { children: ReactNode }) {
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<State>({ client: null, initialized: false, error: null });
  const retry = useCallback(() => {
    setState(current => ({ ...current, initialized: false, error: null }));
    setAttempt(current => current + 1);
  }, []);
  useEffect(() => {
    const client = new LabClient({ outputs, reactionId, endpoint, snapshotUrl, graphUrl, fetch, eventSourceFactory,
      reconnect, requestTimeoutMs });
    let active = true;
    setState({ client, initialized: false, error: null });
    const unsubscribe = client.onConnectionStatusChange(status => {
      if (active && status.error && !status.reconnecting) setState({ client, initialized: false, error: status.error });
    });
    void client.initialize().then(
      () => { if (active) setState({ client, initialized: true, error: null }); },
      error => {
        if (active) setState({
          client, initialized: false, error: error instanceof DrasiError ? error : new DrasiError('SERVER_UNAVAILABLE'),
        });
      },
    );
    return () => { active = false; unsubscribe(); void client.disconnect(); };
  }, [attempt, outputs, reactionId, endpoint, snapshotUrl, graphUrl, fetch, eventSourceFactory, reconnect, requestTimeoutMs]);
  return <DrasiClientProvider value={{ ...state, retry }}>{children}</DrasiClientProvider>;
}
