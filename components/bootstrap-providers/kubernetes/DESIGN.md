# Kubernetes snapshot design

## Declaration and construction

`KubernetesSnapshotFactory` publishes implementation/configuration version 1
of `drasi.bootstrap-provider/kubernetes-snapshot`. Both `describe` and
`create` call `KubernetesBootstrapConfig::from_value`; parsing and validation
perform no environment access, file reads, network calls, clock reads,
credential resolution or worker spawning. Rules that refuse a setting name
that setting. Common selection options and connection schema retain their
shared change marks. `to_value` preserves omitted optional connection objects
and omitted shared default members, without retaining unredacted secret
values outside the shared connection type.

The output is quiescent, unpaired and in the served source namespace. It
binds no source progress and returns no watermarks. Read-only,
independent-state metadata permits an independent read; it does not upgrade
the consistency guarantee. The declared identity is common
`Selection::element_identity_for(&ConnectionConfig)`, compared to the source
by the graph. It includes selection and nonsecret connection fields, never
kubeconfig contents or credentials. Inferred connection and default namespace
bindings still require the same environment.

## Read path

1. Select the configured kinds that can produce requested node labels or
   requested, enabled `OWNS` relations. An empty selection makes no client
   and performs no HTTP calls.
2. Obtain a client with the shared `ConnectionConfig` and `None` activation
   credentials. The bootstrap SDK provides no activation-credential hook.
3. Discover each selected GVK with the configured HTTP-call deadline and
   response byte limit. Require `list`, not `watch`, and use discovery's
   plural and namespaced flag.
4. Build common `Target`s for the configured namespace scope and use common
   list parameters for selectors and page size. Count every discovery and
   list request against `maxApiCalls` and every list page against `maxPages`.
5. Read each response incrementally with a byte limit before decoding.
   Reject a page exceeding the requested item count. Map each object with
   common `Mapper`, refusing missing UIDs or failed mappings.
6. Bound each serialized graph element, encode it with `GraphChangeCodec`
   on the served stream, number only emitted records from 1, and send through
   the bounded channel.

The raw HTTP reader is local because kube-client's convenience list and
discovery methods collect response bodies without the provider's byte
limit. Resource selection, mapping, target scopes and list parameters remain
shared with the source.

Lists do not form a cross-target transaction. No timestamp, resourceVersion,
independent-state flag or matching identity establishes a handover to a
source watch. Exact starting state requires quiescent writers throughout
the read; coordinated handover and replay are not implemented.

## Ownership and errors

An SDK `SnapshotWorker<bool>` owns the async read. Its run result is `true`
only after all selected targets complete; cancellation returns `false`.
One lifecycle lock serializes snapshot creation, the stream's final join,
and stop. The stream retains its own `SnapshotRun`, checks `is_current`
before reading and joining, and cancels that run on drop. A stopped stream
therefore cannot join or cancel a replacement worker.

The whole worker future has `maxDurationMs`, including client creation,
discovery, all pages, mapping and channel backpressure. Each client request
also has `requestTimeoutMs`, covering headers and its entire bounded body.
An injected client's middleware can retry internally; these wire attempts
are not separately counted by `maxApiCalls`, but remain under both deadlines.
Stop cancels the future and uses the SDK's graceful, ownership-retaining
join. There are no detached tasks or external state to erase.

The channel carries records only. Closing it is not proof of success:
the stream must join the current worker and inspect its successful run
result before ending. API errors, 410 token expiry, malformed responses,
missing UIDs, mapping failures and exhausted limits surface as stream
errors with operation/target context. Partial output is never declared a
complete snapshot. Errors are logged once by `SnapshotWorker`; stop does not
report a run's failure a second time.
API failures retain common `errors::classify` taxonomy: authentication,
configuration, unsupported or transient, with the original operation cause.
