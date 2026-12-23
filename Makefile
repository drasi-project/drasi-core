# Makefile for Drasi Core

# RUSTFLAGS for Clippy linting
# Lint configuration lives in [workspace.lints] in Cargo.toml;
# RUSTFLAGS just ensures warnings are errors.
RUSTFLAGS := -Dwarnings

.PHONY: test test-workspace test-doc test-serial clippy clippy-fix help build-test-plugins build-workspace-test-plugins build-host-sdk-test-plugins \
       test-host-sdk test-host-sdk-features test-dynamic-plugins check-plugin-dependencies \
       build-context-fixtures test-plugin-context observability-demo observability-demo-smoke observability-demo-suite-smoke \
       observability-demo-controls observability-demo-latency observability-demo-postgres observability-demo-postgres-smoke \
       observability-demo-incoming-trace \
       build-telemetry-fixtures test-plugin-telemetry test-query-observability \
       test-network-plugins test-mysql-plugins test-postgres-plugins test-sqlite-plugins test-storedproc-crash test-paired-crash \
       test-mssql-plugins check-code-names check-publish-cycles spec \
       build-plugins build-plugins-release list-plugins \
       publish-plugins publish-plugins-dry-run publish-plugins-release \
       publish-all publish-all-dry-run

# Default target
help:
	@echo "Available targets:"
	@echo "  test                      - Run foundation, workspace and Host SDK tests in parallel with cargo-nextest, then doctests"
	@echo "  test-workspace            - The part of test without the Host SDK (the CI job Rust Unit Tests)"
	@echo "  test-doc                  - Run the workspace and Host SDK doctests (cargo test --doc)"
	@echo "  test-serial               - Previous serial libtest run of the same tests (--test-threads=1, one binary at a time)"
	@echo "  clippy                    - Run cargo clippy with same configuration as CI"
	@echo "  build-test-plugins        - Build every library that tests load: all plugins and fixtures"
	@echo "  test-host-sdk             - Build test plugins and run host-sdk tests with cargo-nextest"
	@echo "  test-host-sdk-features    - Run the host-sdk tests of its other feature selections"
	@echo "  test-salesforce-ffi       - Build the Salesforce plugin and run its FFI integration tests"
	@echo "  test-dynamic-plugins      - Run each plugin's unit tests with its dynamic-plugin exports"
	@echo "  test-plugin-context       - Build SDK-only context fixtures and qualify the plugin context ABI"
	@echo "  test-plugin-telemetry     - Build real SDK libraries and qualify shared telemetry"
	@echo "  test-query-observability  - Rebuild the query library and verify authoritative observations"
	@echo "  observability-demo        - Run the main HTTP-only telemetry demo; Ctrl-C cleans up"
	@echo "  observability-demo-controls - Run HTTP-only signal controls"
	@echo "  observability-demo-incoming-trace - Verify an incoming HTTP trace ID and parent, then leave the demo live"
	@echo "  observability-demo-latency - Run HTTP-only fast/slow handled-branch latency"
	@echo "  observability-demo-postgres - Run the optional PostgreSQL-only CDC demo"
	@echo "  observability-demo-postgres-smoke - Verify optional PostgreSQL CDC and clean up"
	@echo "  observability-demo-smoke  - Verify demo traces/metrics/logs and clean up automatically"
	@echo "  observability-demo-suite-smoke - Verify all three scenarios and the signal-policy matrix"
	@echo "  test-network-plugins      - Build network plugins and run wire/loopback tests"
	@echo "  test-mysql-plugins        - Build MySQL plugins and run isolated Podman delivery-reaction and replication tests"
	@echo "  test-postgres-plugins     - Build PostgreSQL plugins and run the Podman source, bootstrap and reaction tests"
	@echo "  test-mssql-plugins        - Run SQL Server tests with an explicitly configured isolated fixture"
	@echo "  test-storedproc-crash     - Kill a child delivering through the MySQL/PostgreSQL procedure reactions (Podman)"
	@echo "  test-paired-crash         - Kill a child around paired source/provider handover and mid-transaction (Podman, SQLite)"
	@echo "  test-sqlite-plugins       - Build SQLite plugins and run Host component tests"
	@echo "  check-plugin-dependencies - Check plugin dependency isolation"
	@echo "  check-code-names          - Refuse retired plugin-model words and transitional names in code"
	@echo "  check-publish-cycles      - Refuse a versioned dev-dependency cycle between publishable crates"
	@echo "  spec                      - Typecheck the formal models in lib/spec and run their TLC checks (Quint, JDK)"
	@echo "  build-plugins             - Build all dynamic plugins (debug)"
	@echo "  build-plugins-release     - Build all dynamic plugins (release)"
	@echo "  list-plugins              - List all discovered dynamic plugin crates"
	@echo "  publish-plugins-dry-run   - Show what would be published (no push)"
	@echo "  publish-plugins           - Publish plugins to OCI registry (per-arch tags, SIGN=1 to cosign)"
	@echo "  publish-plugins-release   - Publish release plugins (per-arch tags, SIGN=1 to cosign)"
	@echo "  publish-all               - Build and publish all architectures (SIGN=1 to cosign)"
	@echo "  publish-all-dry-run       - Dry run of publish-all"
	@echo "  help                      - Show this help message"

# Features to enable for clippy linting.
# We avoid --all-features because bundled-jq triggers a flaky jq source build.
# The jq feature (system libjq) covers the same Rust code.
CLIPPY_FEATURES := drasi-middleware/all,drasi-host-sdk/registry,drasi-host-sdk/fetcher,drasi-host-sdk/watcher,drasi-continuous-model-query/middleware-jq

clippy:
	RUSTFLAGS="$(RUSTFLAGS)" cargo clippy --locked --workspace --all-targets --features "$(CLIPPY_FEATURES)"

clippy-fix:
	RUSTFLAGS="$(RUSTFLAGS)" cargo clippy --locked --workspace --all-targets --features "$(CLIPPY_FEATURES)" --fix

# Build the cdylib plugins required by host-sdk integration tests.
# Plugins are built individually to avoid feature unification issues.
# Plugins are copied to target/debug/plugins/ to match xtask build-plugins layout.
PLUGIN_TARGET_DIR := $(if $(CARGO_TARGET_DIR),$(CARGO_TARGET_DIR),target)
PLUGIN_OUT_DIR := $(PLUGIN_TARGET_DIR)/debug/plugins
MYSQL_PACKAGES := drasi-source-mysql \
                        drasi-bootstrap-provider-mysql \
                        drasi-reaction-storedproc-mysql
POSTGRES_PACKAGES := drasi-source-postgres \
                        drasi-bootstrap-provider-postgres \
                        drasi-reaction-storedproc-postgres
MSSQL_PACKAGES := drasi-source-mssql \
                        drasi-bootstrap-provider-mssql \
                        drasi-reaction-storedproc-mssql
SQLITE_PACKAGES := drasi-bootstrap-provider-sqlite drasi-source-sqlite
HOST_TEST_FEATURES := test-support,registry,fetcher,watcher
# Each Host SDK feature selection builds in its own Cargo profile (Cargo.toml),
# apart from the workspace tests in `dev`: Cargo keeps one build of each plugin
# crate per profile, so selections that shared one rebuilt the plugin crates
# and relinked their tests on every run. HOST_SDK_BASE is the Host SDK without
# features; the fixtures of `build-test-plugins` are built the same way.
HOST_SDK := --cargo-profile test-host -p drasi-host-sdk --features $(HOST_TEST_FEATURES)
HOST_SDK_OTEL := --cargo-profile test-host-otel -p drasi-host-sdk --features otel-context
HOST_SDK_BASE := --cargo-profile test-host-base -p drasi-host-sdk

# Tests run under cargo-nextest (https://nexte.st): one process per test, in
# parallel. Serial groups, slow-test timeouts and the CI retry profile live in
# .config/nextest.toml; set NEXTEST_PROFILE=ci to use the CI profile. Nextest
# does not run doctests, so `test-doc` runs them with `cargo test --doc`.
NEXTEST := cargo nextest run --locked --no-fail-fast
HOST_OTEL_TESTS := --test plugin_execution_context --test plugin_telemetry --test plugin_handled_branch_latency --test query_observability
HOST_NO_DEFAULT_TESTS := --test metrics_telemetry --test plugin_handled_branch_latency

# CI runs the parts of `test` as separate jobs: `test-workspace` and
# `test-host-sdk-features` in test.yml, and the rest of `test-host-sdk` in
# test-ffi.yml.
test:
	$(MAKE) test-workspace
	$(MAKE) test-host-sdk

test-workspace:
	$(NEXTEST) -p drasi-core-types -p drasi-contracts -p drasi-plugin-abi -p drasi-plugin-sdk --lib
	$(MAKE) build-workspace-test-plugins
	$(NEXTEST) --workspace --exclude drasi-host-sdk
	cargo test --locked --workspace --exclude drasi-host-sdk --doc --no-fail-fast

# Doctests for the same crates and features as `test`.
test-doc:
	cargo test --locked --workspace --exclude drasi-host-sdk --doc --no-fail-fast
	cargo test --locked --profile test-host -p drasi-host-sdk --features $(HOST_TEST_FEATURES) --doc --no-fail-fast

# Fallback: the previous serial run with libtest, one test at a time and one
# test binary after another. Use it to rule out parallelism when a test fails
# only under `make test`.
test-serial:
	cargo test --locked -p drasi-core-types -p drasi-contracts -p drasi-plugin-abi -p drasi-plugin-sdk --lib
	$(MAKE) build-test-plugins
	cargo test --locked --workspace --exclude drasi-host-sdk --no-fail-fast -- --test-threads=1
	cargo test --locked --profile test-host -p drasi-host-sdk --features $(HOST_TEST_FEATURES) --no-fail-fast -- --test-threads=1
	cargo test --locked --profile test-host-otel -p drasi-host-sdk --features otel-context $(HOST_OTEL_TESTS) -- --test-threads=1
	cargo test --locked --profile test-host-base -p drasi-host-sdk --no-default-features $(HOST_NO_DEFAULT_TESTS) -- --test-threads=1

build-test-plugins: build-telemetry-fixtures
	bash .github/scripts/build-test-plugins.sh

# Only the libraries that tests outside the Host SDK load (those of
# drasi-instance-host). A test that needs another one fails naming it.
comma := ,
space := $(subst ,, )
WORKSPACE_TEST_LIBRARIES := drasi-bootstrap-provider-sqlite \
                        drasi-continuous-model-arithmetic \
                        drasi-continuous-model-middleware \
                        drasi-continuous-model-query \
                        drasi-identity-provider-test-fixture \
                        drasi-reaction-capture \
                        drasi-secret-store-file \
                        drasi-source-counter \
                        drasi-source-sqlite \
                        drasi-test-components \
                        instance-host-fixture
build-workspace-test-plugins:
	bash .github/scripts/build-test-plugins.sh --only $(subst $(space),$(comma),$(strip $(WORKSPACE_TEST_LIBRARIES)))

# Only the libraries that Host SDK tests load.
build-host-sdk-test-plugins: build-telemetry-fixtures
	bash .github/scripts/build-test-plugins.sh --only plugins,host-sdk-fixtures

# Build test plugins, then run host-sdk integration tests.
test-host-sdk: build-host-sdk-test-plugins
	@echo "=== Running host-sdk integration tests ==="
	$(NEXTEST) $(HOST_SDK)
	$(MAKE) test-host-sdk-features
	cargo test --locked --profile test-host -p drasi-host-sdk --features $(HOST_TEST_FEATURES) --doc --no-fail-fast
	@echo "=== host-sdk integration tests passed ==="

# The Host SDK tests that need `otel-context` or no default features. The
# query plugin is the only plugin library they load.
test-host-sdk-features: build-telemetry-fixtures
	bash .github/scripts/build-test-plugins.sh --only drasi-continuous-model-query
	$(NEXTEST) $(HOST_SDK_OTEL) $(HOST_OTEL_TESTS)
	$(NEXTEST) $(HOST_SDK_BASE) --no-default-features $(HOST_NO_DEFAULT_TESTS)

test-salesforce-ffi:
	cargo build --locked --lib -p drasi-source-salesforce --features drasi-source-salesforce/dynamic-plugin
	cargo test --locked -p drasi-source-salesforce --features drasi-source-salesforce/dynamic-plugin \
		--test ffi -- --test-threads=1

# Run each plugin's unit tests with its dynamic-library exports enabled. One
# package per invocation: two exporting plugins must never be linked together.
test-dynamic-plugins:
	@set -e; plugins="$$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(" ".join(sorted(p["name"] for p in json.load(sys.stdin)["packages"] if "drasi-plugin" in (p.get("metadata") or {}))))')"; \
	test -n "$$plugins"; \
	for plugin in $$plugins; do \
		echo "=== $$plugin [dynamic-plugin]"; \
		$(NEXTEST) --no-tests=warn -p $$plugin --features $$plugin/dynamic-plugin --lib; \
	done

check-plugin-dependencies:
	python3 -B -m unittest discover -s ci -p test_plugin_dependencies.py
	python3 ci/check_plugin_dependencies.py

check-code-names:
	python3 -B -m unittest discover -s ci -p test_code_names.py
	python3 ci/check_code_names.py

# A publishable crate must not have a versioned dev-dependency on a crate that
# depends on it: crates.io cannot publish either one first.
check-publish-cycles:
	cargo run --locked -p xtask -- check-publish-dependency-cycles

# The formal models of the graph's lifecycle, data flow and recovery
# (lib/spec/README.md). Needs Quint 0.35.0 and a JDK 17 or later.
spec:
	python3 -B lib/spec/check.py

build-context-fixtures:
	cargo build -p drasi-plugin-sdk --example execution_context_fixture --features otel-context --locked

test-plugin-context: build-context-fixtures
	$(NEXTEST) $(HOST_SDK_OTEL) --test plugin_execution_context

build-telemetry-fixtures: build-context-fixtures
	cargo build -p drasi-plugin-sdk --example telemetry_fixture --example handled_branch_fixture --no-default-features --locked

test-plugin-telemetry: build-telemetry-fixtures test-query-observability
	$(NEXTEST) $(HOST_SDK_OTEL) --test plugin_telemetry --test plugin_execution_context --test plugin_handled_branch_latency
	$(NEXTEST) $(HOST_SDK_BASE) --no-default-features $(HOST_NO_DEFAULT_TESTS)

test-query-observability: build-test-plugins
	$(NEXTEST) $(HOST_SDK_OTEL) --test query_observability
	$(NEXTEST) $(HOST_SDK_BASE) --no-default-features --test query_observability

.PHONY: test-handled-branch-ownership
test-handled-branch-ownership:
	cargo build --manifest-path lib/tests/handled-branch-ownership/Cargo.toml -p handled-branch-ownership-fixture --locked
	cargo test --manifest-path lib/tests/handled-branch-ownership/Cargo.toml -p handled-branch-ownership --locked

observability-demo:
	bash examples/lib/observability/demo.sh

observability-demo-smoke:
	bash examples/lib/observability/demo.sh --smoke

observability-demo-incoming-trace:
	DEMO_INCOMING_TRACE=true bash examples/lib/observability/demo.sh

observability-demo-controls:
	bash examples/lib/observability/demo.sh --scenario controls

observability-demo-latency:
	bash examples/lib/observability/demo.sh --scenario latency

observability-demo-postgres:
	bash examples/lib/observability/demo.sh --scenario postgres

observability-demo-postgres-smoke:
	bash examples/lib/observability/demo.sh --scenario postgres --smoke

observability-demo-suite-smoke:
	bash examples/lib/observability/demo.sh --suite-smoke

test-mssql-plugins: build-test-plugins
	$(NEXTEST) $(foreach package,$(MSSQL_PACKAGES),-p $(package)) --lib
	cargo test --locked --profile test-host-base -p drasi-host-sdk --test mssql_components -- --include-ignored --test-threads=1

test-network-plugins: build-test-plugins
	$(NEXTEST) -p drasi-network-common -p drasi-reaction-sse -p drasi-source-otel
	cargo test --locked -p drasi-network-common -p drasi-reaction-sse -p drasi-source-otel --doc
	$(NEXTEST) $(HOST_SDK_BASE) --test network_loopback --test network_wire --test otel_loopback

test-mysql-plugins: build-test-plugins
	$(NEXTEST) $(foreach package,$(MYSQL_PACKAGES),-p $(package)) --lib
	cargo test --locked --profile test-host-base -p drasi-host-sdk --test mysql_components -- --include-ignored --test-threads=1
	cargo test --locked --profile test-host-base -p drasi-host-sdk --test mysql_replication -- --include-ignored --test-threads=1

test-postgres-plugins: build-test-plugins
	$(NEXTEST) $(foreach package,$(POSTGRES_PACKAGES),-p $(package)) --lib
	cargo test --locked --profile test-host-base -p drasi-host-sdk --test postgres_components -- --include-ignored --test-threads=1

test-storedproc-crash: build-test-plugins
	cargo test --locked --profile test-host-base -p drasi-host-sdk --test storedproc_crash -- --include-ignored --test-threads=1

test-paired-crash: build-test-plugins
	cargo test --locked --profile test-host-base -p drasi-host-sdk --test paired_crash -- --include-ignored --test-threads=1

test-sqlite-plugins: build-test-plugins
	$(NEXTEST) $(foreach package,$(SQLITE_PACKAGES),-p $(package)) --lib
	$(NEXTEST) $(HOST_SDK_BASE) --test sqlite_components

# === Plugin Build & Publish (via xtask) ===

# Build all dynamic plugins (debug)
build-plugins:
	cargo run -p xtask -- build-plugins

# Build all dynamic plugins (release)
build-plugins-release:
	cargo run -p xtask -- build-plugins --release

# List all discovered dynamic plugin crates
list-plugins:
	cargo run -p xtask -- list-plugins

# Show what would be published (dry run)
# Usage: make publish-plugins-dry-run [PRE_RELEASE=dev.1] [ARCH_SUFFIX=linux-amd64]
publish-plugins-dry-run:
	cargo run -p xtask -- publish-plugins --dry-run $(if $(PRE_RELEASE),--pre-release $(PRE_RELEASE),) $(if $(ARCH_SUFFIX),--arch-suffix $(ARCH_SUFFIX),)

# Publish built plugins to OCI registry (requires OCI_REGISTRY_PASSWORD or GHCR_TOKEN)
# Usage: make publish-plugins [PRE_RELEASE=dev.1] [REGISTRY=ghcr.io/myorg] [ARCH_SUFFIX=linux-amd64] [SIGN=1]
publish-plugins:
	cargo run -p xtask -- publish-plugins $(if $(PRE_RELEASE),--pre-release $(PRE_RELEASE),) $(if $(REGISTRY),--registry $(REGISTRY),) $(if $(ARCH_SUFFIX),--arch-suffix $(ARCH_SUFFIX),) $(if $(SIGN),--sign,)

# Publish release-built plugins
# Usage: make publish-plugins-release [PRE_RELEASE=dev.1] [REGISTRY=ghcr.io/myorg] [ARCH_SUFFIX=linux-amd64] [SIGN=1]
publish-plugins-release:
	cargo run -p xtask -- publish-plugins --release $(if $(PRE_RELEASE),--pre-release $(PRE_RELEASE),) $(if $(REGISTRY),--registry $(REGISTRY),) $(if $(ARCH_SUFFIX),--arch-suffix $(ARCH_SUFFIX),) $(if $(SIGN),--sign,)

# All architectures to build and publish
PUBLISH_TARGETS ?= x86_64-unknown-linux-gnu:linux-amd64 \
                   aarch64-unknown-linux-gnu:linux-arm64 \
                   x86_64-unknown-linux-musl:linux-musl-amd64 \
                   aarch64-unknown-linux-musl:linux-musl-arm64 \
                   x86_64-pc-windows-gnu:windows-amd64 \
                   x86_64-apple-darwin:darwin-amd64 \
                   aarch64-apple-darwin:darwin-arm64

# Build and publish all architectures
# Usage: make publish-all [PRE_RELEASE=dev.1] [REGISTRY=ghcr.io/myorg] [SIGN=1]
# Skips targets that fail to build (e.g., macOS targets on Linux)
# Each architecture is published with its own tag suffix (e.g., 0.1.8-linux-amd64)
# The client auto-appends the correct suffix when installing.
publish-all:
	@SUCCEEDED=0; FAILED=0; \
	for entry in $(PUBLISH_TARGETS); do \
		TARGET=$$(echo $$entry | cut -d: -f1); \
		SUFFIX=$$(echo $$entry | cut -d: -f2); \
		echo ""; \
		echo "=== Building and publishing $$TARGET ($$SUFFIX) ==="; \
		if cargo run -p xtask -- build-plugins --release --target $$TARGET && \
		   cargo run -p xtask -- publish-plugins --release --target $$TARGET \
		     $(if $(PRE_RELEASE),--pre-release $(PRE_RELEASE),) \
		     $(if $(REGISTRY),--registry $(REGISTRY),) \
		     $(if $(SIGN),--sign,) \
		     --arch-suffix $$SUFFIX; then \
			SUCCEEDED=$$((SUCCEEDED + 1)); \
		else \
			echo "  ⚠ Skipping $$TARGET (build or publish failed)"; \
			FAILED=$$((FAILED + 1)); \
		fi; \
	done; \
	echo ""; \
	echo "=== Publish complete: $$SUCCEEDED succeeded, $$FAILED failed ==="; \
	if [ $$SUCCEEDED -eq 0 ]; then exit 1; fi

# Dry run of publish-all (builds but doesn't push)
publish-all-dry-run:
	@for entry in $(PUBLISH_TARGETS); do \
		TARGET=$$(echo $$entry | cut -d: -f1); \
		SUFFIX=$$(echo $$entry | cut -d: -f2); \
		echo ""; \
		echo "=== [DRY RUN] Building $$TARGET ($$SUFFIX) ==="; \
		cargo run -p xtask -- build-plugins --release --target $$TARGET || \
			echo "  ⚠ Skipping $$TARGET (build failed)"; \
		cargo run -p xtask -- publish-plugins --release --target $$TARGET \
		  $(if $(PRE_RELEASE),--pre-release $(PRE_RELEASE),) \
		  $(if $(REGISTRY),--registry $(REGISTRY),) \
		  --arch-suffix $$SUFFIX --dry-run || true; \
	done