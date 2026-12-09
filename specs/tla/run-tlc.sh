#!/usr/bin/env bash
set -euo pipefail

TLA_VERSION="v1.8.0"
TLA_URL="https://github.com/tlaplus/tlaplus/releases/download/${TLA_VERSION}/tla2tools.jar"
TLA_SHA256="28db9aefb82351b746c3d87cfab58a9c82ae704ebcc9ee7544b79e68462d6f1b"

CM_VERSION="202612012002"
CM_URL="https://github.com/tlaplus/CommunityModules/releases/download/${CM_VERSION}/CommunityModules-deps-${CM_VERSION}.jar"
CM_SHA256="8271a0f6aeba89b4491c597a19ddf9c08e38405455d767af622d887892f4d71d"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
CACHE_DIR="${SCRIPT_DIR}/.cache"
TLA_JAR="${CACHE_DIR}/tla2tools-${TLA_VERSION}.jar"
CM_JAR="${CACHE_DIR}/CommunityModules-deps-${CM_VERSION}.jar"

mkdir -p "${CACHE_DIR}"

ensure_jar() {
    local url="$1"
    local path="$2"
    local expected_sha="$3"
    local label="$4"

    if [[ ! -f "${path}" ]]; then
        echo "Downloading ${label}..."
        curl -fsSL "${url}" -o "${path}"
    fi

    local actual_sha
    if command -v sha256sum >/dev/null 2>&1; then
        actual_sha="$(sha256sum "${path}" | awk '{print $1}')"
    else
        actual_sha="$(shasum -a 256 "${path}" | awk '{print $1}')"
    fi

    if [[ "${actual_sha}" != "${expected_sha}" ]]; then
        rm -f "${path}"
        echo "SHA-256 mismatch for ${label}! Expected ${expected_sha}, got ${actual_sha}" >&2
        exit 1
    fi
}

ensure_jar "${TLA_URL}" "${TLA_JAR}" "${TLA_SHA256}" "tla2tools.jar (${TLA_VERSION})"
ensure_jar "${CM_URL}"  "${CM_JAR}"  "${CM_SHA256}"  "CommunityModules-deps.jar (${CM_VERSION})"

run_tlc() {
    local name="$1"
    local module="$2"
    local config="$3"
    local json_trace="${4:-}"
    local extra_flag="${5:-}"

    echo ""
    echo "=== Running TLC: ${name} (${module} / ${config}) ==="

    local tlc_flags=(-workers auto -cleanup -config "${config}" "${module}")
    if [[ -n "${extra_flag}" ]]; then
        tlc_flags=("${extra_flag}" "${tlc_flags[@]}")
    fi
    if [[ -z "${json_trace}" ]]; then
        # Bounded model checking intentionally terminates at MAX_EVENTS / Error states;
        # trace validation keeps deadlock checking ON so any rejected step fails loudly.
        tlc_flags=(-deadlock "${tlc_flags[@]}")
    fi

    if command -v java >/dev/null 2>&1 && [[ "${USE_DOCKER:-0}" != "1" ]]; then
        if [[ -n "${json_trace}" ]]; then
            local abs_trace
            abs_trace="$(cd "$(dirname "${json_trace}")" && pwd)/$(basename "${json_trace}")"
            (cd "${SCRIPT_DIR}" && JSON="${abs_trace}" java -XX:+UseParallelGC \
                -cp "${TLA_JAR}:${CM_JAR}" tlc2.TLC "${tlc_flags[@]}")
        else
            (cd "${SCRIPT_DIR}" && java -XX:+UseParallelGC \
                -cp "${TLA_JAR}:${CM_JAR}" tlc2.TLC "${tlc_flags[@]}")
        fi
    elif command -v docker >/dev/null 2>&1; then
        local docker_extra=()
        if [[ -n "${json_trace}" ]]; then
            local trace_dir trace_base
            trace_dir="$(cd "$(dirname "${json_trace}")" && pwd)"
            trace_base="$(basename "${json_trace}")"
            docker_extra+=(-v "${trace_dir}:/traces:ro" -e "JSON=/traces/${trace_base}")
        fi
        docker run --rm \
            -v "${SCRIPT_DIR}:/specs" \
            -w /specs \
            "${docker_extra[@]}" \
            eclipse-temurin:21-jre-alpine \
            java -XX:+UseParallelGC \
                -cp "/specs/.cache/tla2tools-${TLA_VERSION}.jar:/specs/.cache/CommunityModules-deps-${CM_VERSION}.jar" \
                tlc2.TLC "${tlc_flags[@]}"
    else
        echo "Error: neither 'java' nor 'docker' is available on PATH." >&2
        exit 1
    fi
}

case "${1:-all}" in
    --trace)
        shift
        [[ $# -ge 1 ]] || { echo "Usage: $0 --trace <path-to-trace.ndjson>" >&2; exit 1; }
        run_tlc "Trace: $(basename "$1")" "DurabilityTrace.tla" "DurabilityTrace.cfg" "$1"
        echo ""
        echo "Trace validated successfully against DurabilityProtocol.tla!"
        ;;
    --validate-rust-traces)
        TRACE_DIR="${SCRIPT_DIR}/traces"
        mkdir -p "${TRACE_DIR}"
        echo "=== Running Rust durability trace-emitting tests ==="
        (cd "${REPO_ROOT}" && DRASI_TLA_TRACE_DIR="${TRACE_DIR}" \
            cargo test -p lib-integration-tests --test tla_trace_validation -- --test-threads=1)
        shopt -s nullglob
        traces=("${TRACE_DIR}"/*.ndjson)
        [[ ${#traces[@]} -gt 0 ]] || { echo "No .ndjson traces emitted into ${TRACE_DIR}!" >&2; exit 1; }
        for t in "${traces[@]}"; do
            run_tlc "Rust Trace: $(basename "${t}")" "DurabilityTrace.tla" "DurabilityTrace.cfg" "${t}"
        done

        BAD_TRACE="${TRACE_DIR}/_negative_violation.ndjson"
        cat > "${BAD_TRACE}" <<'EOF'
{"action":"WalStartAppend","seq":1}
{"action":"WalCommitAppend","seq":1,"walPersisted":[1],"walCommittedMax":1,"walPrunedUpTo":0}
{"action":"QueryBeginAndStage","seq":1}
{"action":"QueryCommit","sourceSeq":1,"resultSeq":1,"outbox":[1],"appliedSeqs":[1],"liveCount":1}
{"action":"ReactionCommitCheckpoint","seq":1,"gen":0}
EOF
        set +e
        run_tlc "Negative sanity check (checkpoint without side effect)" "DurabilityTrace.tla" "DurabilityTrace.cfg" "${BAD_TRACE}" "-noGenerateSpecTE"
        bad_rc=$?
        set -e
        rm -f "${BAD_TRACE}"
        if [[ ${bad_rc} -eq 0 ]]; then
            echo "ERROR: TLC unexpectedly accepted an invalid trace!" >&2
            exit 1
        fi
        echo "OK: TLC rejected invalid trace as expected (exit ${bad_rc})."
        echo ""
        echo "All Rust durability traces validated against DurabilityProtocol.tla!"
        ;;
    all)
        run_tlc "DurabilityProtocolStrict"    "DurabilityProtocol.tla"   "DurabilityProtocolStrict.cfg"
        run_tlc "DurabilityProtocolAutoReset" "DurabilityProtocol.tla"   "DurabilityProtocolAutoReset.cfg"
        run_tlc "MultiQueryWalPruning"        "MultiQueryWalPruning.tla" "MultiQueryWalPruning.cfg"
        run_tlc "SessionAtomicity"            "SessionAtomicity.tla"     "SessionAtomicity.cfg"
        echo ""
        echo "All TLA+ model checks passed!"
        ;;
    DurabilityProtocolStrict)
        run_tlc "DurabilityProtocolStrict"    "DurabilityProtocol.tla"   "DurabilityProtocolStrict.cfg"
        ;;
    DurabilityProtocolAutoReset)
        run_tlc "DurabilityProtocolAutoReset" "DurabilityProtocol.tla"   "DurabilityProtocolAutoReset.cfg"
        ;;
    MultiQueryWalPruning)
        run_tlc "MultiQueryWalPruning"        "MultiQueryWalPruning.tla" "MultiQueryWalPruning.cfg"
        ;;
    SessionAtomicity)
        run_tlc "SessionAtomicity"            "SessionAtomicity.tla"     "SessionAtomicity.cfg"
        ;;
    *)
        echo "Unknown argument '$1'. Use: all | DurabilityProtocolStrict | DurabilityProtocolAutoReset | MultiQueryWalPruning | SessionAtomicity | --trace <file> | --validate-rust-traces" >&2
        exit 1
        ;;
esac
