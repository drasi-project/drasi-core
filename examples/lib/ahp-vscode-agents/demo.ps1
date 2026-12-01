# Copyright 2026 The Drasi Authors.
# SPDX-License-Identifier: Apache-2.0
#
# Start a fresh Postgres, run the demo, and remove Postgres when the demo exits.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

docker compose down --volumes 2>&1 | Out-Null
try {
    docker compose up --detach --wait
    if ($LASTEXITCODE -ne 0) { throw 'Postgres did not start' }
    cargo run @args
} finally {
    docker compose down --volumes 2>&1 | Out-Null
}