# Copyright 2026 The Drasi Authors.
# SPDX-License-Identifier: Apache-2.0
#
# Start a fresh Postgres, run the demo, and remove Postgres when the demo exits.
Set-Location $PSScriptRoot

# Compose writes progress to stderr; check exit codes rather than stopping on it.
function Remove-Postgres { docker compose down --volumes *> $null }

Remove-Postgres
try {
    docker compose up --detach --wait
    if ($LASTEXITCODE -ne 0) { throw 'Postgres did not start' }
    cargo run @args
} finally {
    Remove-Postgres
}