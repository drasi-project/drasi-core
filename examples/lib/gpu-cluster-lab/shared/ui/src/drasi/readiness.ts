// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
//
// Adapted from validateNativeSseGraph in examples/native-sse-client/index.tsx of the Drasi Server repository,
// reading the lab's own /graph endpoint.

import { DrasiError, type DrasiErrorDetails } from '@drasi/ui-core';
import { parseGraph, stateClass, type GraphComponent, type LabGraph } from '../labGraph';

/**
 * One graph output the browser reads: its `id` (the input's label in the SSE
 * reaction, which is the producer's name unless the input sets `as`), and the
 * component and output port that produce its data. A source or a continuous
 * model may be an output.
 */
export type LabOutput = { readonly id: string; readonly component: string; readonly port: string };

const OUTPUT_ROLES = ['source', 'continuousModel'];
const SSE_REACTION_KIND = 'drasi.reaction/sse';

function requireRunning(component: GraphComponent, details: DrasiErrorDetails): void {
  const stateDetails = { ...details, resourceStatus: component.state };
  switch (stateClass(component.state)) {
    case 'running': return;
    case 'changing': throw new DrasiError('RESOURCE_STARTING', stateDetails);
    default:
      throw new DrasiError(component.state === 'Stopped' ? 'RESOURCE_STOPPED' : 'RESOURCE_UNAVAILABLE', stateDetails);
  }
}

/**
 * The instance runs; the reaction is listed as an SSE reaction and runs; each
 * output's producer is listed as a source or continuous model and runs. The
 * endpoint does not list the reaction's inputs: a snapshot request for an
 * output the reaction does not serve reports that output instead.
 */
export function checkGraphReadiness(graph: LabGraph, outputs: readonly LabOutput[], reactionId: string): void {
  if (!graph.running) throw new DrasiError('RESOURCE_UNAVAILABLE');
  const named = (name: string) => graph.components.find(component => component.name === name);
  const reactionDetails: DrasiErrorDetails = { resourceKind: 'reaction', resourceId: reactionId };
  const reaction = named(reactionId);
  if (!reaction) throw new DrasiError('REACTION_NOT_FOUND', reactionDetails);
  if (reaction.role !== 'reaction' || reaction.kind !== SSE_REACTION_KIND) {
    throw new DrasiError('INCOMPATIBLE_RESOURCE', reactionDetails);
  }
  requireRunning(reaction, reactionDetails);
  for (const output of outputs) {
    const details: DrasiErrorDetails = { resourceKind: 'query', resourceId: output.id };
    const producer = named(output.component);
    if (!producer) throw new DrasiError('QUERY_NOT_FOUND', details);
    if (!OUTPUT_ROLES.includes(producer.role)) throw new DrasiError('INCOMPATIBLE_RESOURCE', details);
    requireRunning(producer, details);
  }
}

/** Reads a /graph response, mapping failures to drasi-ui's error codes. */
export async function readGraphResponse(response: Response, details: DrasiErrorDetails): Promise<LabGraph> {
  const errorDetails = { ...details, status: response.status };
  if (!response.ok) {
    throw new DrasiError(
      response.status === 401 ? 'UNAUTHENTICATED' :
      response.status === 403 ? 'FORBIDDEN' :
      response.status === 404 ? 'INSTANCE_NOT_FOUND' : 'SERVER_UNAVAILABLE',
      errorDetails,
    );
  }
  try {
    return parseGraph(await response.json());
  } catch {
    throw new DrasiError('INVALID_PAYLOAD', errorDetails);
  }
}
