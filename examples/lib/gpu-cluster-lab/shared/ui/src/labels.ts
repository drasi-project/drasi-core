const labels = {
  region: { westeurope: 'West Europe', northeurope: 'North Europe', eastus: 'East US', '*': 'All regions' },
  scenario: { baseline: 'Baseline fleet', fragmentation: 'Memory fragmentation', 'regional-boundary': 'Regional policy' },
  profile: {
    'assistant-v1': 'Qwen2.5-32B assistant', 'chat-v1': 'Llama3.1-8B chat',
    'embeddings-v1': 'BGE embeddings', 'reranker-v1': 'BGE reranker', custom: 'Custom resource requirements',
  },
  data: { 'demo-open': 'Synthetic demo data', 'customer-eu-documents': 'Example customer EU documents' },
  classification: { synthetic: 'Synthetic', restricted: 'Restricted' },
  purpose: { demo: 'Demo', 'customer-support': 'Customer support' },
  policy: { 'demo-permissive': 'Demo processing policy', 'customer-eu-processing': 'Customer processing policy', unresolved: 'Policy not identified' },
  health: { healthy: 'Recent report', unreachable: 'Report overdue', unknown: 'Report status unknown' },
  authorization: { allow: 'Allowed', deny: 'Not allowed', unknown: 'Unknown' },
  execution: { running: 'Running', suspended: 'Paused by policy', fenced: 'Stopped by policy' },
  placement: {
    confirmed: 'Confirmed by GPU reports', 'awaiting-plan': 'New plan proposed; waiting to save',
    'awaiting-application': 'Saved; waiting to apply',
    'awaiting-measurements': 'Applied; waiting for GPU reports', blocked: 'Not fully confirmed', unknown: 'Plan status unknown',
  },
  outcome: { feasible: 'Complete plan found', infeasible: 'No complete plan fits', unknown: 'Outcome unknown' },
  stage: { committed: 'Saved to database', diagnostic: 'Analysis only' },
  // The kinds the control service records, then the kinds the simulator records.
  event: {
    'scenario-loaded': 'Scenario loaded', committed: 'Plan saved', infeasible: 'No complete plan fits',
    'solver-unknown': 'Optimizer result unknown',
    'component-status': 'Component status changed', 'execution-running': 'Replica running', 'replica-moved': 'Replica moved',
    suspended: 'Processing paused by policy', fenced: 'Processing stopped by policy', applied: 'Plan applied',
  },
  // Names of the graph's components, as the definition and /graph spell them.
  component: {
    postgres: 'Database change feed', 'postgres-bootstrap': 'Database initial load', tables: 'Current table rows',
    policy: 'Policy evaluator', simulator: 'GPU simulator', solver: 'Placement optimizer',
    'capacity-check': 'Capacity-only comparison', 'plan-proposals': 'Plan proposals to the control service',
    'gpu-demo-ui': 'Dashboard updates', 'gpu-db-indexes': 'Index storage',
  },
  role: {
    source: 'Sources', bootstrapProvider: 'Initial load', continuousModel: 'Continuous models',
    reaction: 'Reactions', service: 'Services',
  },
  // DrasiLib's component states, as /graph spells them.
  lifecycle: {
    Pending: 'Pending', Creating: 'Creating', Blocked: 'Blocked', CreationFailed: 'Creation failed', Stopped: 'Stopped',
    Starting: 'Starting', Running: 'Running', Quiescing: 'Pausing for a change', Quiesced: 'Paused for a change',
    Stopping: 'Stopping', Failed: 'Failed', Disposing: 'Removing',
  },
  query: {
    'ui-gpus': 'GPUs', 'ui-workloads': 'Workloads', 'ui-placements': 'Placement plan', 'ui-resilience': 'Failure recovery',
    'ui-decisions': 'Decisions', 'ui-status': 'Fleet status', 'ui-timeline': 'Timeline', 'ui-clusters': 'Regional clusters', 'ui-policy': 'Policy',
  },
} as const;

// Unknown identifiers remain visible; presentation must not invent a successful state.
export function label(category: keyof typeof labels, value: string): string {
  const values: Readonly<Record<string, string>> = labels[category];
  return values[value] ?? value;
}

export type StatusTone = 'good' | 'warning' | 'danger';

export function reportTone(health: string, stale = false): StatusTone {
  if (stale || health === 'unknown') return 'warning';
  return health === 'healthy' ? 'good' : health === 'unreachable' ? 'danger' : 'warning';
}

export function queryRetrying(status: string): boolean {
  return ['initial-loading', 'resynchronizing', 'reconnecting', 'stale-last-good-data'].includes(status);
}

// The reason codes of a decision, which the control service writes, then those of a policy result, which the policy writes.
const reasons: Readonly<Record<string, string>> = {
  'fixture-setup': 'Starting scenario',
  'scheduling-input-changed': 'Configuration, policy or observed capacity changed',
  'no-complete-plan': 'No complete plan satisfies the current constraints',
  'solver-unknown': 'Optimizer did not establish a complete result',
  'region-not-permitted': 'This region is not allowed by the policy',
  'purpose-not-permitted': 'This processing purpose is not allowed by the data policy',
  'classification-not-permitted': 'This data classification is not allowed by the policy',
  'customer-mismatch': 'The data customer does not match the policy customer',
  'invalid-policy-context': 'Required policy information is invalid or unavailable',
};
export function reasonText(value: string): string {
  return reasons[value] ?? (/^[a-z][a-z0-9-]+$/.test(value) ? `Reason code: ${value}` : value);
}
