#!/bin/bash
# Regenerate converted seeds from the YAML-based examples, then validate every seed.
set -e
W=$(cd "$(dirname "$0")" && pwd)
S=$(dirname "$W")
CORE=$(git -C "$S" rev-parse --show-toplevel)
cd "$(dirname "$CORE")"
FILES=$( (git -C drasi-server ls-files 'config/*.yaml' 'dev-tools/react/examples/config/server.yaml' 'examples/configs/*.yaml' \
  'examples/getting-started/server-config.yaml' 'examples/getting-started/configs/*.yaml' 'examples/github-webhooks/server-config.yaml' \
  'examples/mysql/server.yaml' 'examples/observability/drasi-server.yaml' 'examples/observability/postgres-config.yaml' \
  'examples/observability/server-config.yaml' \
  'examples/playground/app/examples/playground/server/playground.yaml' 'examples/postgres/recipes/*.yaml' \
  'solutions/*.yaml' | sed 's#^#drasi-server/#'; \
  git -C learning-drasi-server ls-files 'tutorials/*/server-config.yaml' 'tutorials/getting-started/configs/*.yaml' | sed 's#^#learning-drasi-server/#') )
python3 "$W/convert.py" $FILES > /dev/null
# Hand-maintained (runtime-created components): drasi-server/examples/trading/trading.yaml,
# drasi-server/examples/playground/server/playground.yaml, learning-drasi-server/tutorials/trading/trading.yaml,
# drasi-server/examples/move-a-wall/server.yaml
python3 "$W/validate.py" "$S"
