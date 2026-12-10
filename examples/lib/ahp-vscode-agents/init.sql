-- Copyright 2026 The Drasi Authors.
-- SPDX-License-Identifier: Apache-2.0

CREATE TABLE tasks (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    title text NOT NULL,
    instructions text NOT NULL,
    status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'ready', 'done')),
    -- Budgets for the agent working on the task; NULL means unlimited.
    tool_call_budget int,
    token_budget int
);
ALTER TABLE tasks REPLICA IDENTITY FULL;

-- Tools agents must not use, by AHP tool name (e.g. powershell, apply_patch).
CREATE TABLE tool_policies (
    tool_name text PRIMARY KEY,
    reason text NOT NULL
);
ALTER TABLE tool_policies REPLICA IDENTITY FULL;

CREATE PUBLICATION drasi_tasks FOR TABLE tasks, tool_policies;
