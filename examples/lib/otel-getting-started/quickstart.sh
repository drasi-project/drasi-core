#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

./setup.sh
export RUST_LOG="${RUST_LOG:-info}"
export OTEL_HOST="${OTEL_HOST:-0.0.0.0}"
export OTEL_GRPC_PORT="${OTEL_GRPC_PORT:-14317}"
echo "Drasi OTLP source will listen on ${OTEL_HOST}:${OTEL_GRPC_PORT}"
echo "Send telemetry to the Collector at http://127.0.0.1:4317"
exec cargo run --bin otel-getting-started
