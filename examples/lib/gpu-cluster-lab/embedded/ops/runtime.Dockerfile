FROM rust:1.95-bookworm AS build
ARG TARGETARCH
ARG CARGO_BUILD_JOBS=1
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS} CARGO_INCREMENTAL=0
RUN apt-get update -qq && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev libpq-dev libjq-dev libonig-dev protobuf-compiler \
    libprotobuf-dev cmake clang libclang-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /workspace
COPY embedded/.build/runtime-src/ ./
RUN mkdir -p /workspace/licenses && \
    if [ -f /workspace/drasi-core/core/src/hashing/spooky.rs ]; then \
      cp /workspace/drasi-core/core/src/hashing/LICENSE-MIT /workspace/licenses/SpookyHash-LICENSE-MIT; \
    fi
WORKDIR /workspace/drasi-core/examples/lib/gpu-cluster-lab/embedded
RUN --mount=type=cache,id=gpu-lab-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=gpu-lab-runtime-linux-${TARGETARCH},target=/workspace/target \
    export CARGO_TARGET_DIR=/workspace/target JQ_LIB_DIR=/usr/lib/$(gcc -dumpmachine) && \
    cargo build --locked --release --bin gpu-runtime && \
    cp "$CARGO_TARGET_DIR/release/gpu-runtime" /workspace/gpu-runtime

FROM debian:bookworm-slim
RUN apt-get update -qq && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 libpq5 libjq1 libonig5 curl \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /workspace/gpu-runtime /app/gpu-runtime
COPY --from=build /workspace/source-manifest.json /app/source-manifest.json
COPY --from=build /workspace/licenses/ /app/licenses/
ENV GPU_STATE_DIR=/var/lib/gpu-runtime
RUN mkdir -p /var/lib/gpu-runtime && chown 65532:65532 /var/lib/gpu-runtime
USER 65532:65532
CMD ["/app/gpu-runtime"]
