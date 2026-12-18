# Normal DrasiLib instance host

`drasi-instance-host` is a reusable hosting library and thin executable. Every
instance, including a parent, child or grandchild, embeds the **same normal
DrasiLib**. There is no child evaluator, remote continuous model, `next` RPC, or
cross-process Rust resource interface.

A component that names an [isolation group](../../docs/reference/graph-definition.md#isolation-groups)
(`isolation: <group>`)
runs in the group's **child instance**: this executable in its own local
process, started and supervised by the parent. The host links DrasiLib's
built-in [bridge](../bridge/README.md) (`drasi.source/bridge` and
`drasi.reaction/bridge`, registered from `drasi_bridge::built_in`), which
carries the data that crosses an isolation boundary; it is internal
infrastructure, not a plugin from the allowlist. Supervision relationships do
not define the data-flow graph.

## Configuration and persistent identity

A minimal manifest is:

```json
{
  "version": 2,
  "instanceId": "orders",
  "stateDir": "/absolute/private/orders",
  "plugins": [],
  "definition": {"version": 1}
}
```

Run it with:

```sh
drasi-instance-host --config /absolute/path/orders.json
```

The application supplies absolute, normalized paths. The state directory must
be owner-only (`0700`), must not traverse symlinks, and must be short enough for
a Unix socket (`stateDir/c.sock`, at most 100 bytes). A process-exclusive file
lock prevents overlapping instance owners. `identity.json` permanently binds
the directory to `instanceId`; a new generation never deletes or resets it.

The manifest version is `2`; any other version is refused. Manifest keys and
enum values are camelCase, and unknown keys are refused. `definition` is the
instance's graph definition and is required.

Additional fields:

| Field | Meaning |
|---|---|
| `definition` | The instance's graph definition (`drasi_lib::definition::GraphDefinition`). It is not part of the manifest fingerprint. |
| `temporaryDirectory` | Optional absolute directory for the instance's temporary content: its temporary stores and, for isolated components, the generated bridge sockets and each child instance's temporary directory beneath it. Isolated components need it, and its socket paths must stay within 100 bytes. |
| `plugins` | Exact native-library allowlist: `{"path":"/absolute/plugin.so","sha256":null}`. An optional SHA-256 pin is checked before loading. No directory discovery. |
| `configurationStore` | Optional `{"keyFile":"/absolute/private/key"}`. Uses existing encrypted redb management, at `stateDir/configuration.redb`. Key file is owner-only, exactly 32 raw bytes, and must survive restart. |
| `providers` | Named host provider instances (at most 32), each a `ProviderSelector` `{"kind", "version"?, "configurationVersion", "configuration"}`: secret stores and identity providers from the allowlisted `plugins`, and the statically linked RocksDB state store `drasi.state-store/rocksdb` (sharing the `runtime` RocksDB budget, stored under `stateDir/indexes/<name>`). Secret stores are constructed first; other providers may reference them by name, and every provider may reference the reserved `environment` resolver (`env:NAME`). Resource entries name instances, e.g. `{"kind":"stateStore","provider":"local"}`. |
| `runtime` | Host executor, child count, control framing, diagnostics, deadline and shared RocksDB budgets described below. |
| `stopStages` | Explicit ordered composition cuts, described below. |

The normal Host SDK `PluginRegistry`, `HostManagementResources` entries,
standard factories and public DrasiLib management APIs remain the
authorities. Supported middleware recipes register `map` and `relabel`; this is
not a second component registry. Configuration persistence is **opt-in**.
Without redb, `definition` seeds the instance at each start. With redb, it
seeds the instance only when the store holds no configuration; otherwise the
host applies it as the desired state (`DrasiLib::apply_definition`), so the
stored configuration moves to the manifest's definition at every start. A
definition applied through the control channel therefore lasts until the next
start only if the manifest holds it too. The host passes no parameter values;
it passes `temporaryDirectory` when the manifest has one.

Host/child manifests are privileged, owner-only JSON, not encrypted
processing-state backups. Prefer unresolved secret references instead of
literal credentials in definitions. Accepted redb definitions use the existing
encrypted store. Processing state, configuration state and host observations are
different things.

### Bridge TLS and durable resources

The bridge endpoints take TLS from their own `tls` configuration value (the
bridge's `bridgeTls` recipe; a source requires `server` credentials and
a reaction `client` credentials), resolved by the endpoint at Start against the
process working directory. Absolute paths are recommended. There is no second
certificate parser or plaintext fallback. For example:

```json
{
  "kind": "bridgeTls",
  "version": 1,
  "role": "client",
  "trustRoots": ["/etc/drasi/certs/root.der"],
  "certificateChain": ["/etc/drasi/certs/client.der"],
  "privateKey": "/etc/drasi/certs/client.pk8",
  "peerCertificateSha256": "<64 lowercase hexadecimal characters>"
}
```

Durable ingress uses the existing `QosChannel` **`StateStore`** resource in
`admission`; a durable egress keeps its sender mapping under its own
`mappingDirectory`. The executable wraps the SDK resolver with
`InstanceResources`, which forwards every recipe and retains weak access to the
resolved QoS journals, so composition shutdown can read a durable ingress
journal's subscriber progress. Use one resolver per instance/graph. See the
[bridge contract](../bridge/README.md).

### Isolated components and child instances

A component runs in an isolation group's child instance when its entry names
the group (`isolation: gpu`); the definition's top-level `isolation` section
holds each group's settings (a `description` for now). The parent is in total
control:

- It compiles the whole definition, assigns every name and ID, stores one
  configuration and journals one change. Connections across an isolation
  boundary are generated bridge pairs (a bridge reaction beside the
  producer, a bridge source beside the subscriber); they are never authored or
  exported. A pair carries the producer's current contents as well as its
  changes, so a subscriber starts from them as it would beside the producer.
  The parent's graph runs only its own share.
- Each group's child is this executable, launched with a manifest the parent
  derives from its own: ID `<parent>.<group>`, state directory
  `stateDir/i/<group>`, the parent's `plugins`, `providers` and `runtime`, the
  parent's quiesce stages that name only the group's components, no
  definition and no configuration store. Its environment arrives in the
  launch frame: the parent's instance ID (its DrasiLib runs under it, with
  the parent's component IDs), the run's parameter values and a temporary
  directory beneath the parent's. Environment variables are inherited.
- The child keeps no configuration of its own. A task per group sends the
  child its share whenever the share changes and whenever the child starts:
  it reads the child's configuration (`Configuration`), computes the
  operations that make it the share, and sends them with the `replace` and
  `restart` directives for the child's components (`ApplyOperations`, applied
  by `DrasiLib::apply_operations` without compiling). A child that refuses
  its share fails the parent's reconciliation with the child's reason.
- Moving a component into, out of or between groups deletes it and creates
  a new component, with a new ID, in the other instance; it starts fresh. A
  group no component names any more has its child stopped and released.
- A child that exits unexpectedly is started again under supervision (100 ms
  backoff, doubling to 5 s while it fails to become ready) and receives its
  share again; meanwhile its components are reported failed in the parent's
  status. A volatile generated bridge carries on after either end starts
  again (see the [bridge design](../bridge/DESIGN.md)); what was in
  flight is lost, and the subscribers that start again start from the
  producer's contents as they are then.

Generated bridges are volatile Unix-socket links under the parent's
temporary directory; a connection whose pipe asks for durable delivery
(`qos`) is refused at its field for now.

The generic executable supplies its own executable path when launching
children, without a shell. Library embedders explicitly supply their host
executable to `ChildSupervisor::new` / `run`; manifests cannot choose
arbitrary commands.

## Control and lifecycle

`control.json` is an owner-only local credential record containing a fresh
random token and process-generation UUID. It is not a data-plane credential.
Control uses a separate Unix socket, 4-byte big-endian lengths, bounded JSON,
version negotiation, exact instance/generation/request correlation, and
authentication before every operation. Allocation is bounded before frame
decoding; the JSON recursion limit remains enabled.

`ControlClient` exposes synchronous and asynchronous requests. Use
`request_async` from Tokio. Operations include:

- version/capability handshake and live status;
- privileged accepted configuration and revision;
- definition apply (`apply`: a `definition`, `mode`, `expected_revision` and
  `directives`; the control request ID is the apply's request ID) and
  reconciliation;
- explicit local start and component quiesce;
- composition stop, stop/repair/force of an exactly identified owned child;
- operation-result lookup; executable-only force exit.

Mutating requests enter a bounded, generation-local idempotency ledger before
execution. Reusing a request ID with changed content fails. Accepted operations
survive a disconnected/cancelled caller. A deadline records **incomplete** while
retaining the actual operation future; it does not cancel a commit, release
ownership, or start overlapping work. The ledger does not silently evict old
requests and reinterpret them as new work. When full, new mutations are
rejected; status and executable force exit remain available. Persistent
configuration receipts separately use the normal DrasiLib management contract.

Readiness uses the currently accepted configuration, not an obsolete startup
seed. Required auto-start components must be created and started under the
graph's declared readiness contract, without known failure/degradation. An
explicit readiness-confirmation component must actually report ready; an
independent health value of `Unknown` is not itself failed startup. Internal
inspection nodes and intentionally stopped components do not invent readiness
requirements. This is not inferred from a PID, successful spawn or listener.
Startup errors remain observable through control.
Waiting for missing dependencies keeps the host healthy but not ready. Once
DrasiLib startup returns, management operations remain available even before
readiness: an operator can reconcile, correct the configuration, or stop the
host without waiting for the missing dependency to appear.
The supervisor verifies host version/capabilities, instance ID, generation,
manifest fingerprint (the host settings, without the definition) and health. A cached child observation is explicitly
marked stale when unavailable; unreachable does not mean exited.

One independent supervisor thread owns each instance's child handles. Ownership
is reserved and persisted **before** launch. Cancellation, readiness failure,
stop timeout and force requests retain the handle until `wait`/`try_wait` proves
exit and reaps it. Diagnostics are bounded. Definitions and last-known
observations remain on disk after failure.

A child that exits unexpectedly is restarted automatically with backoff;
`RepairChild` starts an exited child explicitly and requires the exact old,
reaped generation. Successful stop persists stopped intent, including across
parent reconstruction. A changed host process UUID
does not change instance identity, graph namespace, state directory, or bridge
stream identity. Old-generation control requests cannot operate a replacement.
Updating a child manifest does not silently clear a previous stopped intent;
starting a new process after that stop requires explicit repair/start intent.
The supervisor keeps this state under the isolation group's name.
After abrupt owner loss, a newly started parent has **lost ownership**, not a
reaped handle. Explicit repair verifies absence of the old PID and exclusive
access to the stable child state directory before launch. This is recorded
separately as `exit_verified`; `reaped` is not fabricated. A reused/still-live
PID conservatively prevents repair and is never signalled without a retained
`Child` handle.

## Composition shutdown is not `DrasiLib::stop`

The host offers `stop_tree` as a **hosting protocol over normal local APIs**.
It never adds a secret core shutdown mode or infers global drain from empty
local queues.

For a graph without authored bridges, the default is to stop the generated
bridge reactions that send into children, then a child-first graceful
stop/reap, then ordinary local `DrasiLib::shutdown`: nothing the parent sends
is left without a receiver, and the children's bridges into the parent
deliver until the children stop.

For inter-instance data, ordered cuts can be described and validated:

```json
{
  "stopStages": [
    {"kind": "quiesce", "components": ["orders-in", "enrich", "to-child"]},
    {"kind": "stopChild", "group": "child"},
    {"kind": "quiesce", "components": ["from-child", "results"]}
  ]
}
```

Stages name components of this instance's definition by name; the host
resolves each name to its component ID from the stored configuration when it
stops, and refuses a name that is no component. In this example the first
stage quiesces the external input, the outgoing continuous model and the bridge
reaction to the child; the second stops the child instance of isolation
group `child`; the third quiesces the bridge source from the child and the
result reaction. A quiesce stage that names only isolated components is the
child's: the child receives it with its manifest.

Quiesce uses public `GraphControl::quiesce_components` at processing boundaries.
Select the complete local upstream path that must drain, not just a queue
counter. A bridge egress must have an explicit cut before stopping its owned
receiver. Return ingress remains active until its owned sender has stopped.
Each child uses the same protocol recursively. Control stays alive throughout.

After an egress and its complete upstream path quiesce without failure (so the
sender holds no unresolved input), the host connects to the peer receiver's
control lane with the reaction's configuration and client identity
(`BridgeEndpointControl`) and seals it. Only then does the supervisor request
ordinary child `StopTree`.

Before quiescing an ingress, its host observes its own receiver on the control
lane (over TLS with the receiver's own identity, which the receiver admits for
observation only), requires an already sealed, generation-bound `IngressCut`
(`sealed_cut`) and waits until it has drained. Volatile evidence means every
admitted envelope was returned by the source; the subsequent normal graph
quiescence finishes its in-flight forward and downstream processing. Durable
evidence reads the admission journal this instance owns: its accepted position
equals the cut and every subscriber that is not retired processed through it. A child config therefore includes
its own ingress-to-egress quiesce stage. Its return egress finishes while the
parent's return source and control lane are still active.

Final checks revalidate the inlet cuts and quiesce the normal graph before `DrasiLib::shutdown`. Successful shutdown
observations retain the exact cuts in `stop_cuts`. A partial cleanup retries
the same library shutdown without reopening admissions or resuming processing.
No process-control message contains a remote component invocation or a
fabricated data-plane receipt.

This proves only the configured local processing/bridge **admission** boundaries,
not cross-instance atomic completion or external-effect rollback. A missing
cut, unfinished external producer, partition, unhealthy instance, pending
stop or unresolved receipt returns an incomplete/error outcome and retains
ownership. In particular, the generic host refuses to claim an independently
owned remote producer is quiesced without an actual transport-owned sealed cut.
Reference/remote peers are never implicitly launched, replaced or terminated.

Force is separate, explicit and scoped to an entire owned instance process
group. It can resolve process cleanup while leaving prior data/commit outcomes
unknown. It is not component-level preemption or a successful drain.

## Parent death and platform limits

The current implementation supports Unix owned-local hosting (Linux/macOS).
It explicitly rejects unsupported platforms; this is not a Windows named-pipe
implementation or remote-machine provisioner.

Every executable has its own process group. An owned child inherits only the
read end of a dedicated parent lifetime pipe. **Before loading any plugin** it
starts a dedicated OS watchdog thread which blocks on that pipe. EOF or an
invalid ownership message terminates that instance's process group. Parent
writers are close-on-exec and are not inherited by grandchildren. Each
grandchild has the same independent owner pipe, so abrupt parent loss cascades
through the owned hierarchy. Native noncooperative graph work cannot starve
this watchdog through Tokio scheduling.

This is a process-owner watchdog, **not a security sandbox or a kernel-wide
hard process-tree fence**. A whole process suspended by the OS cannot schedule
its watchdog until resumed; arbitrary native code can defeat a cooperative
host's file descriptors or process groups. The policy assumes trusted
plugins and a scheduling OS. Children in uninterruptible kernel work may take
time to exit after `SIGKILL`; the owner retains unresolved cleanup rather than
claiming reaping. Direct children are reaped by their supervisor. On abrupt
owner death, the platform's orphan adopter is responsible for reaping them.
`requireKernelParentDeath` explicitly rejects a requested hard kernel
guarantee rather than presenting this watchdog as one.

Dropping an embedded hosting future requests emergency termination through the
independent child owner; only an awaited successful graceful stop reports
graceful completion. Normal executable exit closes lifetime pipes too.

### Default budgets

- 2 graph workers, 4 Tokio blocking workers per host;
- 8 direct children (maximum configurable: 32), hierarchy depth at most 8;
- 8 concurrent control connections, approximately 1 MiB control frames;
- 128 retained control operations; no unbounded request history;
- 4 KiB retained diagnostics per child;
- 30-second startup/operation budgets, 500-ms peer round trips,
  250-ms health polling;
- 64 MiB shared RocksDB cache/write-buffer budget across this host's registered
  state stores.

Runtime worker budgets are enforced by the executable. Library `run` users
must supply a runtime honoring them. Plugin-owned runtimes, native allocations,
process RSS, CPU affinity and security containment are not hard-limited by
these settings. A requested `requireHardResourceIsolation` is rejected,
never silently downgraded to scheduling budgets.

Large hierarchical status responses explicitly set `observation_truncated`
and omit detailed component/descendant observations instead of exceeding the
control frame budget. Top-level health is computed from all local observed
components before truncation. Use each instance's own authenticated endpoint
to resynchronize details; missing detail is not evidence of health.

## Validation

From the repository root, using the existing shared Cargo target directory:

```sh
mkdir -p target/instance-host-build
export TMPDIR="$PWD/target/instance-host-build"
export CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0
cargo build --locked --offline -p drasi-instance-host --example instance_host_fixture
make build-test-plugins
cargo test --locked --offline -p drasi-instance-host --lib --test processes -- --test-threads=1
```

The fixture is a **real separately loaded plugin SDK library**, not a shell
process or a fake data bridge. A missing library is a test failure with the
build prerequisite. `DRASI_INSTANCE_HOST_FIXTURE` may select a built fixture.
Tests launch the actual same host binary in separate processes and cover:
an isolation group's child started with its share, a change inside the group
applied in the running child, data crossing isolation boundaries both ways
while a component moves out of its group and into another and its child
crashes and restarts; a failure in a child reported in the parent; a durable host applying its
manifest's definition at each start; disconnected control callers; retained timed-out
native cleanup; explicit force/reaping; crash repair and generation fencing;
and abrupt parent death with genuinely non-yielding native grandchild work.
An additional same-executable two-process test sends real graph changes through
separate bridge nodes and an arithmetic library, stops during
traffic, and compares the exact returned results against the actual sealed
frontier before verifying clean process exit. A separate test rejects an empty
but unsealed ingress, proves its listener remains usable, then supplies a real
native seal and retries shutdown.

Test scratch directories are private `.ih-*` directories beneath the
symlink-free `/tmp` (`/private/tmp` on macOS), or beneath
`DRASI_INSTANCE_HOST_TEST_ROOT` when it is set, so the bridge socket paths
stay within 100 bytes whatever the checkout's path; the test owner removes
them. Every wait has a watchdog and every test process has a scoped cleanup
guard.

### Qualified Unix platforms and prepared network peer

The 13 October 2026 checkpoint passed the 7 unit and 10 local process cases on
macOS and Linux, with separately rebuilt Host/plugin libraries. Linux containers
must have an init/reaper (`podman run --init`): parent-death tests require actual
grandchild reaping, not merely a zombie with a signal recorded. The qualification
used Rust 1.95 on Bookworm, the checkout mounted read-only at `/workspace`, a
writable Cargo target at `/build`, and the cached Cargo registry. Real RocksDB
test fixtures also require `libclang-dev`; install build prerequisites in the
owned qualification container, not on another user's host or container.

The additional `network::durable_tls_cross_os_faults_reopen_and_independent_peer_ownership`
case requires a prepared Linux peer with the current Host, standard plugin
library and fixture built under `/build/debug`. Publish its data/control ports
and use the same source checkout as the macOS caller. For the qualified local
VM arrangement, run from the macOS repository root:

```sh
DRASI_NETWORK_CONTAINER=cg-qualification \
DRASI_NETWORK_DATA_ADDRESS=127.0.0.1:35431 \
DRASI_NETWORK_CONTROL_ADDRESS=127.0.0.1:35432 \
DRASI_NETWORK_BIND_DATA_ADDRESS=0.0.0.0:35431 \
DRASI_NETWORK_BIND_CONTROL_ADDRESS=0.0.0.0:35432 \
CARGO_BUILD_JOBS=3 cargo test --locked --offline -p drasi-instance-host \
  --lib --test processes -- --include-ignored --test-threads=1
```

`DRASI_NETWORK_CONTAINER` names the prepared, init-enabled Podman container.
The address variables distinguish the caller-visible published ports from
the peer's bind addresses. Selecting the network case without those prerequisites
fails; it does not silently pass or downgrade to loopback. Run the command above
only after preparing that peer. The default workspace and automatically
provisioned container jobs leave this explicitly configured cross-OS test
ignored; their success does not establish network acceptance.

This is actual macOS-to-Linux-VM networking through the normal mutual-TLS bridge,
with real receipt loss/delay, version/authentication rejection, exact outputs,
RocksDB/encrypted-redb reopen and independent remote-child ownership. A lost
connection does not permit the caller to replace or terminate an independently
owned remote peer. This evidence is not physical cross-machine/production
partition qualification, Windows support or a hard kernel resource boundary.

The adjacent query/merger recovery gate uses normal DrasiLib children and real
RocksDB, not an alternate child evaluator:

```sh
cargo test --locked --offline -p drasi-lib --test queries query_recovery:: -- --test-threads=1
cargo test --locked --offline -p drasi-lib --test transactions time_merge:: -- --test-threads=1
```

Both Unix platforms passed the 51 selected cases. Their parent drivers externally
kill children at six query reset/deprovision and eight merger commit/handoff
boundaries, verify exclusive live storage ownership, and require exact recovery.
Ignored child workers count only through their passing parent drivers.
