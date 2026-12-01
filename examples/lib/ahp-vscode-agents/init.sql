-- Copyright 2026 The Drasi Authors.
-- SPDX-License-Identifier: Apache-2.0

CREATE TABLE tasks (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    title text NOT NULL,
    instructions text NOT NULL,
    status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'ready', 'done'))
);
ALTER TABLE tasks REPLICA IDENTITY FULL;
CREATE PUBLICATION drasi_tasks FOR TABLE tasks;
