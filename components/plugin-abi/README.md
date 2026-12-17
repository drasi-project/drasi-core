# Plugin ABI

This dependency-free crate freezes the C layouts for plugins.
The ABI version is **0.1.0**, independent of crate releases and of the
Source/Reaction/Bootstrap SDK ABI **0.19.0**.
Its two symbols are
`drasi_plugin_metadata` and `drasi_plugin_entry`. Both return a `Status`: when
the plugin's definition failed, each returns a failure whose message says why
(`MetadataFn` leaves its output null), and the Host reports "plugin definition
failed: ..." with the library it was loading.
The extension tables are listed once, with their symbols and table types, in
`extensions!`: the plugin SDK generates its exported entry points from that list
and the Host its symbol resolution and validation (each table implements
`Extension::is_well_formed`).
Metadata is interpreted only through these tables.
The payload contract is **wire version 1**: UUID component identities,
bounded MessagePack with bulk binary buffers and binary computation envelopes.
Other wire versions are rejected. The family magic is `DRASICG0` and the header
major is 0. This does not change BinaryEnvelopeCodec/EnvelopeCodec serialization
version 3.

Wire 2 descriptors carry a port `kind` (`Data` or `Bootstrap`, serialized only
for bootstrap ports). Bootstrap ports are optional graph connections that carry
bootstrap sessions between providers, sources and subscribers. Control
notifications include a typed `BootstrapRequest` that addresses one bootstrap
session to its subscriber edge.

Headers must match the family magic and major before reading any subsequent
field. The ABI stays below 1.0 until it is released: before 1.0 every minor is
breaking, so a host accepts only its own major and minor, whose structure size
must match that minor's layout, and rejects anything else before invoking any
callback. From 1.0 a host accepts the same major with an older or equal minor,
and tables grow only by appending fields in a later minor. Missing metadata, unsupported capabilities and
unknown wire versions are errors. Enum-like ABI fields are integers, not Rust
enums with invalid discriminants.

Borrowed bytes last for one call. Owned buffers and opaque handles are released
only by their producer's function. Operation poll/wake/cancel/release transfers
no Rust futures, trait objects, task-local context, `Arc` or `Bytes`. Retained
owned buffers stay immutable and valid independently of their originating
operation until release; ownership can move between threads and release must be
callable on any thread. This permits decoding directly from the producer's bytes
without transferring a Rust allocation across the ABI. Retained
callbacks remain callable after cancellation until their final release.
Cancellation is not success or rollback. Polling is cooperative and never waits
for I/O. Every exported function and callback must contain Rust panics.

Plugin libraries are pinned for process lifetime. Hot unloading is unsupported.
Native code is trusted in-process code, not a memory or security sandbox.

## Lifecycle and update management

Mutable operations use `ComponentVtable::begin` and producer-owned,
caller-polled operation handles. Lifecycle operations carry a bounded named
MessagePack `LifecycleRequest { version: 1, operation_id, component_id,
generation, deadline_ms?, required?, credentials?, stop_mode?, dispose?, update? }`.
`deadline_ms` is cooperative: expiry is neither completion nor rollback. An
unknown entry in `required` rejects the operation. Lifecycle opcodes are:

| Opcode | Value | Meaning |
|---|---:|---|
| `START` | 1 | Begin an activation after INITIALIZE; credentials only for bound factories |
| `STOP` | 2 | End an activation, including a partial START or a pause; `stop_mode` is `drain` or `abort` |
| `PAUSE` | 7 | Temporary pause retaining the activation; fails `UNSUPPORTED` rather than succeeding as a no-op |
| `INITIALIZE` | 24 | Once per object, before its first START; failure requires DISPOSE |
| `DISPOSE` | 25 | Final retirement after STOP, including partial initialization |
| `RESUME` | 26 | Resume a completed pause, not another START |
| `APPLY` | 28 | Management apply at an accepted Pause or Stop boundary |

`REREAD_CHECK` (31) is not a lifecycle operation. Like `CONTROL`, it runs
independently of data and lifecycle calls, only while the source is started and
only for a source declaring the `reread_check` capability. Its payload is a
MessagePack `SourceCatchUp` and its reply a MessagePack bool: whether the source
can still re-read its live stream after that position.

`SNAPSHOT_COMPLETE` (32) is a data operation of a reaction declaring snapshot
inputs. At each start, after the `SNAPSHOT` envelopes of a snapshot input's
starting state (if any) and before any change, it ends that input's starting
state. Its payload is the input port ID as MessagePack text; its reply is empty.

DISPOSE carries `DisposeRequest { reason, intent, attempt }`. `reason` is
`shutdown`, `removal`, `replacement` or `initializationFailure`; `intent` is
`preserve` or `erase`, and shutdown or initialization failure must preserve.
`erase` is permanent removal of state the component owns, requested only of
factories declaring `erases_owned_state`; there is no separate deletion opcode.
Retries repeat the same reason and intent, so erasure must be idempotent.
For a factory bound to activation credentials, an `erase` DISPOSE also carries
`credentials`, resolved anew for that attempt, because erasing may need the
external system even when the object never started in this process.

There is no factory planner: the host plans every update from the state and
runtime fingerprints `declare` returns (see
[Fingerprints and change marks](../../docs/reference/capabilities.md#fingerprints-and-change-marks)), and the live instance may
only lower its boundary. `capabilities.update_modes` lists the live boundaries
the kind's objects take, `InPlace` and `Restart`; `Recreate` is always possible
and is not listed, and empty means no live update.

`FactoryVtable::declare` is the required, pure instance declaration:
`unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply`; it replaces the describer and the configuration check of ABI
0.1. Its input is JSON `DeclareRequest { request: CreateRequest, descriptor,
bound, unresolved }`: `bound` maps each bound slot to what its resource provides
(claims at the resource), and `unresolved` lists the JSON pointers of secret
values, given as placeholders. It applies the factory's own rules that its
schema cannot express, without construction or I/O, and returns JSON
`{"declared": InstanceDeclaration}` (the instance's claims, which stay within
the kind's four lists in its `FactoryMetadata`, its relational facts and its
state and runtime fingerprints) or `{"refused": ConfigurationRefusal { field?,
message }}` naming the refused setting. A claim outside the kind's lists is an
error of the plugin, never a refusal. A host calls it before committing a change
that adds or updates a component, and before constructing one.

`drasi_plugin_management` is the management table
(`PluginManagement`), used exactly when `capabilities.management` is set,
which is required when `update_modes` is not empty. Its synchronous,
side-effect-free `assess` takes JSON `UpdateRequest { current: CreateRequest,
proposed: CreateRequest }` and returns a JSON `Assessment`, either
`{"outcome": "unsupported", "reason"}` or `{"outcome": "supported", "boundary":
"pause" | "stop" | "replace", "data", "liveFacts"?}`, both bounded by
`MAX_METADATA_BYTES` (1 MiB), using live instance facts. A Host may call it
while the object runs; it takes the component, never the operation slot, so a
data or lifecycle call is never refused because of it. It fails `BUSY` while an
operation holds the component, which the Host may ask again, or `UNSUPPORTED`
when the instance has no opinion; either keeps the plan the fingerprints give. Its `apply` begins an APPLY operation whose
`LifecycleRequest.update` is `ApplyUpdateRequest { operation_id, request, plan,
fingerprint? }`. Replace is never applied to an instance: the host disposes the
old object and constructs anew. A failed apply reports `{"apply": "refused" |
"failed" | "damaged", "nowRequires"?: boundary}` in its failure data. Refused and
failed leave the object unchanged; damaged retires it. An interrupted apply is
never retried on the same object. These declarations are not permission to
discard state: the graph owns data-boundary, storage and downstream safety checks.

Owner-approved reconstruction intent uses a separate named MessagePack creation
envelope: `update_creation_version: 1`, `request: CreateRequest`,
`directive: UpdateDirective { operation_id, plan }`, and optional
`activation_credentials_version: 1` for the negotiated credentials path.
Only declared Recreate plans and nonempty operation IDs are valid. This directive
does not authorize state loss or replace the graph's data-safety checks.
Ordinary construction and pure planning descriptions have no directive.

Successful duplicate transitions acknowledge completion without repeating hooks.
Incomplete initialization must be disposed, not retried on the same object;
partial start needs stop. Stop/disposal/apply cancellation does not roll back or
complete cleanup, and cannot authorize restart. Retained cleanup can be retried.
Disposal fences and settles independent calls/readers; synchronous release is not
its replacement.

## Host services: declared once, bound together

A factory declares the Host services its components are constructed with in
its manifest, `capabilities.services` (`source_progress`,
`source_admission`, `output_snapshot_reads`, `delivery_reaction`, `reaction_batching`,
`bootstrap_coordination`, `activation_credentials`; indexed processing is
`capabilities.indexed_processing`). Hosts read the declaration from the
manifest; there are no per-factory capability probes and no per-service create
callbacks. Manifest validation refuses role violations and contradictory
combinations (admission with a progress owner, a delivery reaction with Host-owned
batching, coordination without source progress) at load.
An extension table a declared service needs (recovery, delivery reaction, batching,
bootstrap coordination, activation credentials) must be present then, or the
library is refused before its entry runs.

`FactoryVtable::create` is the single constructor. Its non-null
`services::ServiceBindings` table carries every Host service bound to this
construction: `admission`, `source_progress`,
`output_snapshots`, `processing` (a `ScheduledProcessing` prefix when
scheduling is declared), the source's retained `coordinator`, and a nonzero
`delivery_reaction` when Host-owned delivery is bound. Null means unbound. The producer
refuses an undeclared binding and a missing required one (indexed processing,
delivery-reaction delivery). Each table is borrowed for the call;
the producer retains what it keeps.

### Source admission

`SourceAdmission` contains a producer-owned,
revocable context with retain/release, bounded caller-polled requests, immutable
identity description and synchronous failure reporting. Plugins copy and retain
the table before returning from creation. All data crosses as bounded
MessagePack or, for a failure reason, at most 4096 UTF-8 bytes.

Admission, producer registration/retirement, status and receipt lookup share the
host graph's bounded service. At most 16 operation handles are outstanding
(`MAX_OUTSTANDING_REQUESTS`; the SDK's `HostAdmission` queues its callers below
it); cancelling/dropping a handle releases its slot. An ADMIT with `wait` waits
for graph activation, mailbox and journal capacity instead of answering `Busy` or
`CapacityExhausted`. Producer metadata is answered even while the source has no
activation (parked or stopped); only ADMIT requires one. Listener failure reporting is
independent of those slots and preserves the first unobserved failure. Requests
perform no host storage work under a plugin runtime: the host graph validates
and commits into its actual outgoing QoS channel. Replacement revokes retained
capabilities before releasing the remote component. There is no unrestricted
store, transaction owner or commit method in this interface.

## Recovery

`drasi_plugin_recovery` serves factories that declare `source_progress`.
The bound `SourceProgress` arrives in `ServiceBindings`;
`PluginRecovery` only inspects the immutable instance retention declaration. That declaration is not proof of a
transaction owner; the host retains and validates its actual local resource.

`SourceProgress` offers retain/release, bounded identity/snapshot reads and owned
`ProgressSubscription` handles. Subscriptions have release, snapshot and
caller-polled wait operations. Frames are at most 1 MiB and 4,096 combined
checkpoint/transport entries; a binding permits 16 subscriptions, each with one
active wait. Reads mark only the encoded observation; cancellation never consumes
an observation. Revocation wakes pending waits and rejects subsequent calls.
There is no storage I/O, forwarding worker, writable progress object or commit
operation. Admission and separate replay progress are contradictory declarations.
An extension without base entry points is malformed.

## Position policy

`drasi_plugin_position_policy` needs no manifest declaration. `PluginPositionPolicy::inspect` returns the instance's immutable
declaration (whether it has a policy), and `position_policy` returns a borrowed
`InputPositionPolicy`, or a null table when there is none. Its
producer-retained immutable context describes a validated checkpoint key and
compares event/handled positions, each at most 65,536 bytes. The callback returns
one MessagePack boolean; invalid positions and comparison failures/panics remain
errors. It never borrows mutable component state or performs I/O, so comparisons
remain available while data processing is pending. The graph owns installation
and revocation; a retained immutable comparator can outlive the component handle.
Absence is valid and does not imply any generic ordering.

## Optional bootstrap and delivery-reaction services

`drasi_plugin_bootstrap` negotiates bootstrap factories,
bounded snapshot streaming and borrowed initialization-state calls. The Host
publishes each bootstrap factory as a graph component with the
`BootstrapProvider` role; a provider instance serves one bootstrap session for
the subscriber named by the session request. Preparation,
snapshot polling, completion and stop retain their provider/generation ownership.
The query owns the final state/watermark commit; a stream end is not that commit.

`drasi_plugin_delivery_reaction` serves factories that declare
`delivery_reaction` (external or transactional mode). Construction goes through the
single create entry with `delivery_reaction` set; the extension carries inspection,
batch/operation calls and batch release.
It reuses component lifecycle handles and the existing revocable transaction
request layout. The Host owns progress and commit; the plugin cannot acknowledge
upstream transport. A full batch uses the existing 64 MiB wire bound, while each
subsequent generation/index/key request is limited to 4096 bytes. Batch release
rejects stale generations or active calls. A handler failure crosses as an ordinary
failure status whose JSON carries the reaction's delivery-failure class (`delivery`:
transient with an optional retry-after, or permanent), never an empty success
response.

`drasi_plugin_logging` (optional, `logging::HostLogger`) is
called once by the host right after loading a library. The plugin SDK installs
a `log` logger that forwards each enabled record (level, target, message) to
the host's callback, so a loaded library's diagnostics reach the host's logger.
The table carries the host's level at load time; it is host-owned and valid for
the process lifetime. On success the plugin writes its own
`logging::PluginLogger` (plugin-owned, process lifetime) to the second
argument; its `set_max_level` changes the library's level after load and
refuses an unknown level code. Both tables carry `logging::VERSION`.

Both extensions leave base tables, strict metadata, ABI 0.1 and wire 2 unchanged.
Only negotiated, bound factories may use them; missing services never imply
recovery guarantees. See the SDK's authoring and lifecycle contracts.

## Output reads and follow

`drasi_plugin_output_reads` and
`drasi_plugin_output_follow` are independent tables. A factory declares the
output ports it serves in manifest `capabilities.output_snapshots`,
`output_replays` and `output_follows` (empty lists are omitted).

`PluginOutputReads::open` returns one producer-owned `OutputReadHandle` per
declared (port, capability), with `request(op, input)` returning an ordinary
operation (`SNAPSHOT`, `COMMITTED_HEAD`, `REPLAY_AFTER`). The handle's `transfer`
callback opens an independently owned, activation-fenced paged transfer for a
large immutable snapshot/replay observation. `PluginOutputFollow::open`
returns a provider handle whose `begin(limits)` writes a **lease handle** and the
operation that opens it; the lease has its own `next(ack)` operations and a
synchronous `release`. Replies are bounded MessagePack: 16 MiB, 16,384 snapshot
records, 1,024 replay envelopes, 16 reads and 16 leases per component. Provider
results, including typed errors, are an `Outcome` inside a successful reply;
lifecycle and transport failures use ABI statuses (`NOT_ACTIVE` 0x2001 while not
started, `CLOSED` once retired). Nothing is truncated: a larger single-message
answer is an explicit limit outcome; paged transfers bound each page rather than
the whole observation. Handles and leases are released once by their holder; a
component's stop, update, disposal or release fences them and ends leases at once.
`next` carries the last observed item index so an unacknowledged item is resent
rather than lost when a cancellation races completion.
