# Running tests

## Types of tests

We apply the [testing pyramid](https://martinfowler.com/articles/practical-test-pyramid.html) to divide our tests into groups for each feature.

- Unit tests: exercise functions and types directly
- Integration tests: exercise features working with dependencies

## Unit tests

From the repository root, the normal local and primary CI entry point is:

```sh
make test
```

It runs the foundational contract/ABI/SDK library tests first, prepares the
plugin libraries once, then runs the workspace and every Host SDK target, and
finally the doctests (`make test-doc`).
The Host SDK is tested separately with `test-support,registry,fetcher,watcher`.
All Cargo invocations use the root lockfile. A failed prerequisite stops the
next stage; use Cargo's reported package/target to investigate it before
working on higher layers.

### Parallel test runs with cargo-nextest

`make test` and the other `make test-*` targets run tests with
[cargo-nextest](https://nexte.st). Nextest runs every test in its own process
and runs tests from all test binaries in parallel on every core. Install it
once:

```sh
cargo install cargo-nextest --locked
```

or use a [prebuilt binary](https://nexte.st/docs/installation/pre-built-binaries/).
CI and the Dev Container install the version pinned in
`.github/scripts/install-nextest.sh`. Nextest does not run doctests, so
`make test-doc` runs them with `cargo test --doc`.

[`.config/nextest.toml`](../../../../.config/nextest.toml) configures the runs:

- The default profile uses all cores, reports tests that run longer than 60
  seconds and stops a test that is still running after the profile's limit.
- Test groups limit how many tests of a set run at once; each group in the
  file states its reason. Use one for tests that share something outside their
  process, such as a fixed port, a fixed path or the container engine
  (`redis-containers`, for the Garnet tests that start Redis), or that load
  the machine and assert wall-clock bounds (`wall-clock-bounds`). Because
  each test has its own process, process-wide state such as environment
  variables, the logger, loaded plugin libraries and global callbacks does not
  need a group.
- The `ci` profile, used by CI through `NEXTEST_PROFILE=ci`, retries only the
  listed timing-sensitive tests. A test that fails and then passes on retry is
  reported as `FLAKY` in the run and in its summary; it is not hidden. Treat a
  flaky report as a bug to fix, not as a pass.

When a test needs isolation, add it to a group (or create one, with its reason)
rather than serializing a whole suite. A test must also pass on its own: under
nextest it cannot rely on an earlier test having set up its process (such as an
installed logger). The few tests that still do are excluded by the profile's
`default-filter`, and `make test-libtest` runs their binaries serially with
libtest until they are fixed. If a test fails only under `make test`,
`make test-serial` runs the previous serial libtest invocation
(`--test-threads=1`, one test binary at a time) to rule out parallelism; it
takes far longer.

The full workspace needs the [build prerequisites](../contributing-code-prerequisites/)
and a Redis-compatible service at `redis://127.0.0.1:6379` (or `REDIS_URL`).
Individual crate unit tests generally need no external service.
Leave `RUST_LOG` unset for tests that assert logging behavior.

For focused work:

```sh
cargo nextest run --locked -p drasi-core-types --lib
make test-host-sdk
make build-test-plugins
cargo nextest run --locked -p drasi-host-sdk --test query_plugin
```

Both `make test` and `make test-host-sdk` prepare the shared libraries.
Direct plugin Cargo commands need `make build-test-plugins` first.
The shared preparation script uses Cargo's actual target directory and
platform library naming; tests load `debug/plugins/`, not ordinary
`debug/` artifacts. Test fixture libraries live in `debug/plugins/examples/`.
Explicit `DRASI_PLUGIN_DIR`, `DRASI_HOST_TEST_PLUGINS_DIR` and fixture-path
overrides remain available for intentional alternative builds; unset stale
overrides for a normal run.

Additional supported feature combinations use ordinary Cargo commands in
`.github/workflows/test.yml`. Run the relevant matrix command locally when
changing those features. There is no separate runtime-profile runner,
test-name inventory, qualification ledger or calendar-based exception gate.

Unit tests live within the crate of each component and can be run with the following command:

```sh
cargo nextest run --locked
```

Plain `cargo test` also works, but runs the tests of each binary as threads of
one process, so tests that change process-wide state can interfere with each
other; add `-- --test-threads=1` when using it for a whole crate.

We require unit tests to be added for new code as well as when making fixes or refactors in existing code. As a basic rule, ideally every PR contains some additions or changes to tests.

Unit tests should run with only the [basic prerequisites](../contributing-code-prerequisites/) installed. Do not add external dependencies needed for unit tests, prefer integration tests in those cases.

## Integration tests

The [shared-tests](../../../../shared-tests/) directory contains a suite of scenario tests that spin up continuous queries, push changes though them and assert the results.  

Running `cargo test` in this directory will run these tests against the in-memory storage implementation.

These scenarios are also shared by the Garnet/Redis and RocksDb storage implementations.  

Running `cargo test` in the `index-garnet` folder will run them against a real Garnet/Redis instance. By default, it will try to use the connection string of `redis://127.0.0.1:6379`, but this can be overridden by setting the `REDIS_URL` environment variable.

Container-backed integration tests are marked `#[ignore]` and run separately
from ordinary workspace tests. CI discovers their `testcontainers`, Redis/k3s
helpers or Podman fixtures, including modules declared with `#[path]`, through
the existing `.github/workflows/test-integration.yml` workflow. It installs
Podman for fixtures that use its CLI and prepares plugins when required.
Locally, start a Docker-compatible API (Podman is supported) and run:

```sh
make build-test-plugins
cargo test --locked -p drasi-source-postgres --test live_transactions -- --ignored --nocapture --test-threads=1
```

These suites stay on `cargo test --test-threads=1`, not nextest: their tests
share one container per suite inside a single test process, and run one at a
time within the suite.

```sh
cargo run --locked -p xtask -- list-integration-test-matrix
```

Running `cargo test` in the `index-rocksdb` folder will run them against a real RocksDb, which is embedded as an in-process library. Running the tests will create a `test-data` directory where the RocksDb files will be stored.

SQL Server tests require an explicitly configured isolated fixture; see the
[fixture instructions](../../../../components/host-sdk/tests/fixtures/mssql/README.md).
With those approved inputs supplied, `make test-mssql-plugins` selects the
ignored database tests. The
[cross-OS instance-host test](../../../../components/instance-host/README.md#qualified-unix-platforms-and-prepared-network-peer)
also needs a prepared peer. Neither is automatically provisioned by ordinary
CI. Missing prerequisites are not passing evidence.

Some ignored tests are subprocess workers. Run their parent tests, not
`--include-ignored` across the whole workspace. A passing default suite does
not claim those service/platform tests passed.
