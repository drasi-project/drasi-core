#!/usr/bin/env bash
# Copyright 2026 The Drasi Authors.
# SPDX-License-Identifier: Apache-2.0
#
# Start a fresh Postgres, run the demo, and remove Postgres when the demo exits.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
teardown() { docker compose down --volumes >/dev/null 2>&1 || true; }
trap teardown EXIT

teardown
docker compose up --detach --wait
cargo run "$@"