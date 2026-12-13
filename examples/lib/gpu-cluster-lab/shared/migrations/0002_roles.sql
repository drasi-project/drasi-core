-- Copyright 2026 The Drasi Authors.
-- Licensed under the Apache License, Version 2.0.

-- gpu_config, gpu_plan and gpu_reader exist before the migrations run;
-- gpu_reset gets its password from `gpu-control init`.
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'gpu_reset') THEN
        CREATE ROLE gpu_reset NOLOGIN;
    END IF;
END $$;
GRANT USAGE ON SCHEMA public TO gpu_config, gpu_plan, gpu_reader, gpu_reset;

-- gpu_config: commands on the configuration tables.
GRANT SELECT, INSERT, UPDATE, DELETE ON regional_clusters, placement_policies, data_profiles,
    gpu_inventory, gpu_telemetry, workload_requirements TO gpu_config;
GRANT SELECT, INSERT ON command_receipts TO gpu_config;

-- gpu_plan: the saved plan, its decisions and the timeline.
GRANT SELECT ON regional_clusters, placement_policies, data_profiles, gpu_inventory,
    gpu_telemetry, workload_requirements, fleet_state TO gpu_plan;
GRANT UPDATE (plan_version, plan_decision_id, plan_config_revision, plan_committed_at)
    ON fleet_state TO gpu_plan;
GRANT SELECT, INSERT, UPDATE, DELETE ON gpu_plan_assignments TO gpu_plan;
GRANT SELECT, INSERT, DELETE ON placement_decisions, placement_decision_moves, fleet_events
    TO gpu_plan;

-- gpu_reader: the replication reader selects every published table.
GRANT SELECT ON regional_clusters, placement_policies, data_profiles, gpu_inventory,
    gpu_telemetry, workload_requirements, fleet_state, gpu_plan_assignments,
    placement_decisions, placement_decision_moves, fleet_events TO gpu_reader;

-- gpu_reset: everything a scenario load replaces. config_revision stays with
-- the trigger.
GRANT SELECT, INSERT, UPDATE, DELETE ON regional_clusters, placement_policies, data_profiles,
    gpu_inventory, gpu_telemetry, workload_requirements TO gpu_reset;
GRANT SELECT ON fleet_state TO gpu_reset;
GRANT UPDATE (scenario, plan_version, plan_decision_id, plan_config_revision, plan_committed_at)
    ON fleet_state TO gpu_reset;
GRANT SELECT, INSERT, UPDATE, DELETE ON gpu_plan_assignments TO gpu_reset;
GRANT SELECT, INSERT, DELETE ON placement_decisions, placement_decision_moves, fleet_events
    TO gpu_reset;
GRANT DELETE ON command_receipts TO gpu_reset;
