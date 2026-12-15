import { DrasiClient } from '@drasi/react/client';
import { expect, it, vi } from 'vitest';

it('the packaged client reads a query as the Server serves it: its definition entry and its status', async () => {
  const path = '/api/v1/instances/gpu-demo/continuous-models/ui-gpus';
  const entry = {
    name: 'ui-gpus',
    kind: 'drasi.continuous-model/query',
    inputs: ['tables', 'simulator'],
    config: { query: 'MATCH (g:gpu_inventory) RETURN g.gpu_id AS gpu_id', outboxCapacity: 128 },
  };
  const status = { name: 'ui-gpus', id: '00000000-0000-4000-8000-000000000001', status: 'Running' };
  const respond = (data: unknown) => new Response(JSON.stringify({ success: true, data, error: null }),
    { status: 200, headers: { 'Content-Type': 'application/json' } });
  const fetch = vi.fn<typeof globalThis.fetch>(async input =>
    respond(String(input).endsWith('/status') ? status : entry));
  const client = new DrasiClient({
    serverUrl: 'http://gpu.example',
    instanceId: 'gpu-demo',
    outputIds: ['ui-gpus'],
    reaction: { id: 'gpu-demo-ui', endpoint: 'http://gpu.example/events/gpu-demo' },
    fetch,
  });
  try {
    const query = await client.getQuery('ui-gpus');
    expect(query.entry).toEqual(entry);
    expect(query.status).toBe('Running');
    expect(fetch).toHaveBeenCalledWith(`http://gpu.example${path}`, expect.objectContaining({ method: 'GET' }));
    expect(fetch).toHaveBeenCalledWith(`http://gpu.example${path}/status`, expect.objectContaining({ method: 'GET' }));
  } finally {
    await client.disconnect();
  }
});
