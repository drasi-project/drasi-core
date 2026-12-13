-- Copyright 2026 The Drasi Authors.
-- Licensed under the Apache License, Version 2.0.

-- Configuration: what operators and the UI edit.
CREATE TABLE regional_clusters (
    cluster_id text PRIMARY KEY CHECK (length(trim(cluster_id)) BETWEEN 1 AND 256),
    name text NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 256),
    region text NOT NULL CHECK (region IN ('westeurope','northeurope','eastus')),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE placement_policies (
    policy_id text PRIMARY KEY CHECK (length(trim(policy_id)) BETWEEN 1 AND 256),
    name text NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 256),
    customer_id text NOT NULL CHECK (length(trim(customer_id)) BETWEEN 1 AND 256),
    allowed_regions text[] NOT NULL,
    allowed_purposes text[] NOT NULL,
    allowed_classifications text[] NOT NULL,
    authority_ref text NOT NULL CHECK (length(trim(authority_ref)) BETWEEN 1 AND 256),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE data_profiles (
    data_profile_id text PRIMARY KEY CHECK (length(trim(data_profile_id)) BETWEEN 1 AND 256),
    customer_id text NOT NULL CHECK (length(trim(customer_id)) BETWEEN 1 AND 256),
    classification text NOT NULL CHECK (classification IN ('synthetic','restricted')),
    policy_id text NOT NULL REFERENCES placement_policies ON DELETE RESTRICT,
    authority_ref text NOT NULL CHECK (length(trim(authority_ref)) BETWEEN 1 AND 256),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE gpu_inventory (
    gpu_id uuid PRIMARY KEY,
    name text NOT NULL UNIQUE CHECK (length(trim(name)) BETWEEN 1 AND 256),
    cluster_id text NOT NULL REFERENCES regional_clusters ON DELETE RESTRICT,
    host_id text NOT NULL CHECK (length(trim(host_id)) BETWEEN 1 AND 256),
    gpu_index smallint NOT NULL CHECK (gpu_index IN (0,1)),
    model text NOT NULL CHECK (model = 'NVIDIA H100 NVL'),
    vm_size text NOT NULL CHECK (vm_size = 'Standard_NC80adis_H100_v5'),
    nominal_vram_gb integer NOT NULL CHECK (nominal_vram_gb = 94),
    memory_mib integer NOT NULL CHECK (memory_mib = 81920),
    compute_units integer NOT NULL CHECK (compute_units = 100),
    failure_domain text NOT NULL CHECK (failure_domain = host_id),
    scheduling_enabled boolean NOT NULL DEFAULT true,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (host_id, gpu_index)
);
CREATE TABLE gpu_telemetry (
    gpu_id uuid PRIMARY KEY REFERENCES gpu_inventory ON DELETE CASCADE,
    powered_on boolean NOT NULL DEFAULT true,
    reporting_enabled boolean NOT NULL DEFAULT true,
    interval_ms integer NOT NULL DEFAULT 1000 CHECK (interval_ms BETWEEN 250 AND 2000),
    background_compute_units integer NOT NULL DEFAULT 10 CHECK (background_compute_units BETWEEN 0 AND 200),
    background_memory_mib integer NOT NULL DEFAULT 0 CHECK (background_memory_mib BETWEEN 0 AND 81920),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE workload_requirements (
    workload_id uuid PRIMARY KEY,
    name text NOT NULL UNIQUE CHECK (length(trim(name)) BETWEEN 1 AND 256),
    model_ref text NOT NULL CHECK (length(trim(model_ref)) BETWEEN 1 AND 256),
    profile_id text NOT NULL CHECK (profile_id IN ('assistant-v1','chat-v1','embeddings-v1','reranker-v1','custom')),
    data_profile_id text NOT NULL REFERENCES data_profiles ON DELETE RESTRICT,
    purpose text NOT NULL CHECK (purpose IN ('demo','customer-support')),
    replicas integer NOT NULL CHECK (replicas BETWEEN 0 AND 32),
    memory_mib_per_replica integer NOT NULL CHECK (memory_mib_per_replica BETWEEN 1 AND 81920),
    compute_units_per_replica integer NOT NULL CHECK (compute_units_per_replica BETWEEN 1 AND 200),
    allowed_gpu_models text[] NOT NULL CHECK (cardinality(allowed_gpu_models) > 0),
    spread_across_domains boolean NOT NULL DEFAULT true,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Fleet state: the loaded scenario, the configuration revision counter and
-- the stamps of the saved plan. One row.
CREATE TABLE fleet_state (
    fleet_id text PRIMARY KEY CHECK (fleet_id = 'demo'),
    scenario text NOT NULL,
    -- Incremented by the config_revision trigger; never decreases.
    config_revision bigint NOT NULL CHECK (config_revision >= 0),
    -- 0 means no plan; never decreases, also across scenario loads.
    plan_version bigint NOT NULL CHECK (plan_version >= 0),
    -- The decision that produced the saved plan.
    plan_decision_id uuid,
    -- The config_revision the saved plan was committed against.
    plan_config_revision bigint NOT NULL CHECK (plan_config_revision BETWEEN 0 AND config_revision),
    plan_committed_at timestamptz NOT NULL
);

-- The saved plan, one row per replica. It has no foreign keys: a plan may
-- refer to a deleted workload or GPU until the fleet is planned again.
CREATE TABLE gpu_plan_assignments (
    fleet_id text NOT NULL DEFAULT 'demo' CHECK (fleet_id = 'demo'),
    workload_id uuid NOT NULL,
    replica_index integer NOT NULL CHECK (replica_index >= 0),
    gpu_id uuid NOT NULL,
    model_ref text NOT NULL,
    profile_id text NOT NULL,
    data_profile_id text NOT NULL,
    purpose text NOT NULL,
    memory_mib integer NOT NULL,
    compute_units integer NOT NULL,
    workload_revision bigint NOT NULL,
    PRIMARY KEY (workload_id, replica_index)
);

-- Decision history. The control service keeps the 64 most recent rows.
CREATE TABLE placement_decisions (
    decision_id uuid PRIMARY KEY,
    sequence bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    fleet_id text NOT NULL DEFAULT 'demo' CHECK (fleet_id = 'demo'),
    stage text NOT NULL CHECK (stage IN ('committed','diagnostic')),
    outcome text NOT NULL CHECK (outcome IN ('feasible','infeasible','unknown')),
    -- Set for committed decisions only.
    plan_version bigint CHECK ((stage = 'committed') = (plan_version IS NOT NULL)),
    config_revision bigint NOT NULL,
    -- The optimizer's input signature; empty for a scenario's own plan.
    scheduling_signature text NOT NULL,
    summary text NOT NULL,
    reason_codes text[] NOT NULL,
    moved_replicas integer,
    new_replicas integer,
    retained_replicas integer,
    pre_plan_free_memory_mib bigint,
    pre_plan_largest_gap_mib bigint,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE placement_decision_moves (
    decision_id uuid NOT NULL REFERENCES placement_decisions ON DELETE CASCADE,
    -- "{workload_id}/{replica_index}"
    replica_id text NOT NULL,
    fleet_id text NOT NULL DEFAULT 'demo' CHECK (fleet_id = 'demo'),
    -- Null for a new replica.
    from_gpu_id uuid,
    to_gpu_id uuid NOT NULL,
    reason text NOT NULL,
    PRIMARY KEY (decision_id, replica_id)
);

-- Timeline. The control service keeps the 128 most recent rows.
CREATE TABLE fleet_events (
    -- 'db/' || sequence, set by the event_id trigger.
    event_id text PRIMARY KEY,
    sequence bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    fleet_id text NOT NULL DEFAULT 'demo' CHECK (fleet_id = 'demo'),
    -- UTC milliseconds.
    time_ms bigint NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint,
    component text NOT NULL,
    kind text NOT NULL,
    message text NOT NULL,
    decision_id uuid,
    plan_version bigint
);

-- Idempotency receipts of create commands. Not published.
CREATE TABLE command_receipts (
    operation_kind text NOT NULL,
    request_key text NOT NULL,
    payload_hash text NOT NULL,
    response jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (operation_kind, request_key)
);

-- Every writer is serialized on one advisory lock; the control service takes
-- the same lock at the start of each transaction.
CREATE FUNCTION gpu_fleet_lock() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(778807123);
    RETURN NULL;
END $$;

-- A row's revision counts its real changes; a client cannot set it.
CREATE FUNCTION gpu_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        NEW.revision := 1;
        NEW.updated_at := clock_timestamp();
    ELSIF (to_jsonb(NEW) - 'revision' - 'updated_at') =
          (to_jsonb(OLD) - 'revision' - 'updated_at') THEN
        NEW.revision := OLD.revision;
        NEW.updated_at := OLD.updated_at;
    ELSE
        NEW.revision := OLD.revision + 1;
        NEW.updated_at := clock_timestamp();
    END IF;
    RETURN NEW;
END $$;

CREATE FUNCTION gpu_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'regional_clusters' THEN
        IF NEW.cluster_id <> OLD.cluster_id OR NEW.region <> OLD.region THEN
            RAISE EXCEPTION 'cluster identity and region are immutable' USING ERRCODE = '23514';
        END IF;
    ELSIF TG_TABLE_NAME = 'gpu_inventory' THEN
        IF (to_jsonb(NEW) - 'name' - 'scheduling_enabled' - 'revision' - 'updated_at') <>
           (to_jsonb(OLD) - 'name' - 'scheduling_enabled' - 'revision' - 'updated_at') THEN
            RAISE EXCEPTION 'GPU hardware and membership are immutable' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER immutable BEFORE UPDATE ON regional_clusters FOR EACH ROW EXECUTE FUNCTION gpu_immutable();
CREATE TRIGGER immutable BEFORE UPDATE ON gpu_inventory FOR EACH ROW EXECUTE FUNCTION gpu_immutable();

-- A set column: a one-dimensional list of distinct values from `allowed`.
CREATE FUNCTION gpu_valid_set(value text[], allowed text[]) RETURNS boolean
LANGUAGE sql IMMUTABLE STRICT AS $$
    SELECT (cardinality(value) = 0 OR (array_ndims(value) = 1 AND array_lower(value, 1) = 1))
       AND value <@ allowed
       AND (SELECT count(DISTINCT v) FROM unnest(value) v) = cardinality(value)
$$;

CREATE FUNCTION gpu_validate_fleet() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) > 8 FROM regional_clusters)
       OR (SELECT count(*) > 16 OR count(DISTINCT host_id) > 8 FROM gpu_inventory)
       OR (SELECT count(*) > 32 OR coalesce(sum(replicas),0) > 32 FROM workload_requirements)
       OR (SELECT count(*) > 32 FROM placement_policies)
       OR (SELECT count(*) > 32 FROM data_profiles) THEN
        RAISE EXCEPTION 'demo fleet bounds exceeded' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (SELECT FROM gpu_inventory GROUP BY host_id HAVING count(DISTINCT cluster_id) > 1) THEN
        RAISE EXCEPTION 'worker cannot span clusters' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (SELECT FROM data_profiles d JOIN placement_policies p USING (policy_id)
               WHERE d.customer_id <> p.customer_id) THEN
        RAISE EXCEPTION 'data/policy customer mismatch' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (
        SELECT FROM placement_policies p
        WHERE NOT gpu_valid_set(allowed_regions, ARRAY['westeurope','northeurope','eastus','*'])
           OR NOT gpu_valid_set(allowed_purposes, ARRAY['demo','customer-support'])
           OR NOT gpu_valid_set(allowed_classifications, ARRAY['synthetic','restricted'])
           OR ('*' = ANY (allowed_regions) AND NOT (
                policy_id = 'demo-permissive' AND customer_id = 'demo'
                AND allowed_regions = ARRAY['*'] AND allowed_purposes = ARRAY['demo']
                AND allowed_classifications = ARRAY['synthetic']))
    ) THEN
        RAISE EXCEPTION 'invalid policy parameters' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (
        SELECT FROM workload_requirements
        WHERE NOT gpu_valid_set(allowed_gpu_models, ARRAY['NVIDIA H100 NVL','*'])
           OR (profile_id = 'assistant-v1' AND
               (model_ref <> 'Qwen/Qwen2.5-32B-Instruct' OR memory_mib_per_replica <> 77824 OR compute_units_per_replica <> 55))
           OR (profile_id = 'chat-v1' AND
               (model_ref <> 'meta-llama/Llama-3.1-8B-Instruct' OR memory_mib_per_replica <> 24576 OR compute_units_per_replica <> 30))
           OR (profile_id = 'embeddings-v1' AND
               (model_ref <> 'BAAI/bge-m3' OR memory_mib_per_replica <> 4096 OR compute_units_per_replica <> 20))
           OR (profile_id = 'reranker-v1' AND
               (model_ref <> 'BAAI/bge-reranker-v2-m3' OR memory_mib_per_replica <> 4096 OR compute_units_per_replica <> 25))
    ) THEN
        RAISE EXCEPTION 'invalid serving profile or GPU model set' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;

-- Counts every real change of a configuration row in fleet_state. It runs
-- with its owner's rights, so the roles that edit configuration need no
-- right to write fleet_state.config_revision themselves.
CREATE FUNCTION gpu_config_revision() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.revision = OLD.revision THEN
        RETURN NULL;
    END IF;
    UPDATE public.fleet_state SET config_revision = config_revision + 1 WHERE fleet_id = 'demo';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'fleet state is not initialized' USING ERRCODE = '55000';
    END IF;
    RETURN NULL;
END $$;

CREATE FUNCTION gpu_fleet_state_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.config_revision < OLD.config_revision OR NEW.plan_version < OLD.plan_version THEN
        RAISE EXCEPTION 'configuration revision and plan version never decrease' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER monotonic BEFORE UPDATE ON fleet_state FOR EACH ROW EXECUTE FUNCTION gpu_fleet_state_guard();

CREATE FUNCTION gpu_event_id() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.event_id := 'db/' || NEW.sequence;
    RETURN NEW;
END $$;
CREATE TRIGGER event_id BEFORE INSERT ON fleet_events FOR EACH ROW EXECUTE FUNCTION gpu_event_id();

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['regional_clusters','placement_policies','data_profiles',
        'gpu_inventory','gpu_telemetry','workload_requirements'] LOOP
        EXECUTE format('CREATE TRIGGER revision BEFORE INSERT OR UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION gpu_revision()',t);
        EXECUTE format('CREATE TRIGGER fleet_bounds AFTER INSERT OR UPDATE OR DELETE ON %I FOR EACH STATEMENT EXECUTE FUNCTION gpu_validate_fleet()',t);
    END LOOP;
    -- Telemetry settings are not part of the configuration revision.
    FOREACH t IN ARRAY ARRAY['regional_clusters','placement_policies','data_profiles',
        'gpu_inventory','workload_requirements'] LOOP
        EXECUTE format('CREATE TRIGGER config_revision AFTER INSERT OR UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION gpu_config_revision()',t);
    END LOOP;
    FOREACH t IN ARRAY ARRAY['regional_clusters','placement_policies','data_profiles',
        'gpu_inventory','gpu_telemetry','workload_requirements','fleet_state','gpu_plan_assignments',
        'placement_decisions','placement_decision_moves','fleet_events','command_receipts'] LOOP
        EXECUTE format('CREATE TRIGGER fleet_lock BEFORE INSERT OR UPDATE OR DELETE ON %I FOR EACH STATEMENT EXECUTE FUNCTION gpu_fleet_lock()',t);
    END LOOP;
    FOREACH t IN ARRAY ARRAY['regional_clusters','placement_policies','data_profiles',
        'gpu_inventory','gpu_telemetry','workload_requirements','fleet_state','gpu_plan_assignments',
        'placement_decisions','placement_decision_moves','fleet_events'] LOOP
        EXECUTE format('ALTER TABLE %I REPLICA IDENTITY FULL',t);
    END LOOP;
END $$;

-- The PostgreSQL source rejects publications that publish TRUNCATE, which it
-- cannot represent as row changes.
CREATE PUBLICATION gpu_demo_publication FOR TABLE regional_clusters, placement_policies,
    data_profiles, gpu_inventory, gpu_telemetry, workload_requirements, fleet_state,
    gpu_plan_assignments, placement_decisions, placement_decision_moves, fleet_events
    WITH (publish = 'insert, update, delete');
