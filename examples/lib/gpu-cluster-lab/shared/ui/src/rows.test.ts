import { describe, it, expect } from 'vitest';
import { queryIds, rowKey, validateRow } from './rows';
import { fixture } from './mock/fixtures';
import { readFileSync } from 'node:fs';

describe('CQ row identity and validation', () => {
  it('accepts sparse deletes without requiring projected fields', () => {
    expect(rowKey('ui-gpus', { gpu_id: 'device-1' })).toBe('device-1');
    expect(rowKey('ui-policy', { id: 'workload/cluster' })).toBe('workload/cluster');
  });
  it('rejects missing identities instead of manufacturing keys', () => {
    expect(() => rowKey('ui-gpus', { name: 'device' })).toThrow();
    expect(() => rowKey('ui-gpus', { gpu_id: 1 })).toThrow();
  });
  it('validates after-images, not sparse before-images', () => {
    expect(() => validateRow('ui-gpus', { gpu_id: 'device-1' })).toThrow();
    expect(validateRow('ui-clusters', { cluster_id: 'eu', name: 'Europe', region: 'westeurope', registered_workers: 0, healthy_gpus: null })).toEqual({
      cluster_id: 'eu', name: 'Europe', region: 'westeurope', registered_workers: 0, healthy_gpus: null,
    });
  });
  it('preserves an unknown policy pair without inventing a policy revision', () => {
    const row = { ...fixture('baseline')['ui-policy'][0], policy_revision: null,
      authorization: 'unknown', current: false, error: 'Policy record missing', allowed_regions: [] };
    expect(validateRow('ui-policy', row)).toEqual(row);
    expect(() => validateRow('ui-policy', { ...row, authorization: 'allow', current: true, error: null })).toThrow('policy metadata');
  });
  it('accepts a decided policy pair whose answer is unknown, and refuses a decided pair with an error', () => {
    const row = { ...fixture('baseline')['ui-policy'][0], authorization: 'unknown', reasons: ['invalid-policy-context'] };
    expect(validateRow('ui-policy', row)).toEqual(row);
    expect(() => validateRow('ui-policy', { ...row, error: 'evaluation failed' })).toThrow('cannot carry an error');
  });
  it('reads the fleet stamps as decimal counters and the solve signature as opaque text', () => {
    const rows = fixture('baseline'), status = rows['ui-status'][0];
    expect(validateRow('ui-status', { ...status, plan_version: '0', scheduling_signature: '' })).toMatchObject({ plan_version: '0' });
    for (const [field, value] of [['config_revision', 1], ['config_revision', '01'], ['plan_version', null], ['scheduling_signature', null]] as const) {
      expect(() => validateRow('ui-status', { ...status, [field]: value })).toThrow();
    }
    const placement = rows['ui-placements'][0];
    expect(validateRow('ui-placements', { ...placement, decision_id: null, desired_plan_version: null, scheduling_signature: '' }).decision_id).toBeNull();
    expect(validateRow('ui-placements', { ...placement, status: 'awaiting-plan' }).status).toBe('awaiting-plan');
    expect(() => validateRow('ui-placements', { ...placement, desired_plan_version: '0' })).toThrow();
    expect(() => validateRow('ui-placements', { ...placement, config_revision: undefined })).toThrow();
    expect(() => validateRow('ui-resilience', { ...rows['ui-resilience'][0], status: 'unknown' })).toThrow();
  });
  it('requires a sequence and one of the two stages on a decision, and no particular shape of an event identity', () => {
    const rows = fixture('baseline'), decision = rows['ui-decisions'][0], event = rows['ui-timeline'][0];
    expect(validateRow('ui-decisions', { ...decision, stage: 'diagnostic', plan_version: null }).plan_version).toBeNull();
    expect(() => validateRow('ui-decisions', { ...decision, sequence: undefined })).toThrow();
    expect(() => validateRow('ui-decisions', { ...decision, sequence: 7 })).toThrow();
    for (const stage of ['candidate', 'rejected']) expect(() => validateRow('ui-decisions', { ...decision, stage })).toThrow('stage');
    expect(validateRow('ui-timeline', { ...event, event_id: 'db/41', event_sequence: '41', component_id: 'control' }).event_id).toBe('db/41');
    expect(validateRow('ui-timeline', { ...event, event_id: 'sim/3', event_sequence: '3', component_id: 'simulator' }).event_id).toBe('sim/3');
  });
  it('accepts only the three states the simulator gives a replica', () => {
    const placement = fixture('baseline')['ui-placements'][0], [replica] = placement.actual as Record<string, unknown>[];
    for (const state of ['running', 'suspended', 'fenced']) {
      expect(() => validateRow('ui-placements', { ...placement, actual: [{ ...replica, state }] })).not.toThrow();
    }
    expect(() => validateRow('ui-placements', { ...placement, actual: [{ ...replica, state: 'fencing-pending' }] })).toThrow('state');
  });
  it('takes the shared rules and data profiles as lists', () => {
    const status = fixture('baseline')['ui-status'][0];
    expect(validateRow('ui-status', { ...status, policy_rules: [], data_profiles: [], policy_rules_current: false }).policy_rules).toEqual([]);
    expect(() => validateRow('ui-status', { ...status, policy_rules: {} })).toThrow('policy_rules');
    expect(() => validateRow('ui-status', { ...status, data_profiles: null })).toThrow('data_profiles');
    const rules = status.policy_rules as Record<string, unknown>[];
    expect(() => validateRow('ui-status', { ...status, policy_rules: [...rules, rules[0]] })).toThrow('Duplicate');
    expect(() => validateRow('ui-status', { ...status, policy_rules: [{ ...rules[0], revision: 1 }, ...rules.slice(1)] })).toThrow('revision');
  });
  it.skipIf(!process.env.GPU_LAB_QUERY_ROWS)('accepts rows captured from the running queries, including the complete shared rules', () => {
    const batches: unknown = JSON.parse(readFileSync(process.env.GPU_LAB_QUERY_ROWS!, 'utf8'));
    if (!Array.isArray(batches)) throw new Error('Expected query row batches');
    expect([...new Set(batches.map(batch => batch.query))].sort()).toEqual([...queryIds].sort());
    let completeRules = 0;
    for (const batch of batches) {
      const query = queryIds.find(id => id === batch.query);
      if (!query || !Array.isArray(batch.rows)) throw new Error('Invalid query row batch');
      expect(batch.rows.length).toBeGreaterThan(0);
      for (const row of batch.rows) {
        validateRow(query, row);
        if (query === 'ui-status' && row.policy_rules.length) {
          const rule = row.policy_rules.find((rule: { policy_id: string }) => rule.policy_id === 'demo-permissive');
          const profile = row.data_profiles.find((profile: { data_profile_id: string }) => profile.data_profile_id === 'demo-open');
          expect(rule.allowed_purposes).toEqual(['demo']);
          expect(profile.classification).toBe('synthetic');
          completeRules++;
        }
      }
    }
    expect(completeRules).toBeGreaterThan(0);
  });
});
