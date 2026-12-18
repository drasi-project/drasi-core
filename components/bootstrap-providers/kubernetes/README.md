# Kubernetes snapshot bootstrap provider

`drasi-bootstrap-provider-kubernetes` provides
`drasi.bootstrap-provider/kubernetes-snapshot`, a standalone, quiescent,
unpaired snapshot of Kubernetes API objects. It uses only the plugin SDK and
`drasi-kubernetes-common` for Drasi-facing APIs.

## Consistency and compatibility

Each selected resource and namespace is listed independently, in bounded
pages. **Writers must remain quiescent for an exact snapshot.** Kubernetes
does not provide this provider a transaction spanning resource kinds or
namespaces. There is no source watermark, source-progress binding, durable
cursor, replay, or exact snapshot-to-watch handover. Observation timestamps
are mapping metadata, not evidence that concurrent lists and watches
converge. A volatile Kubernetes source cannot restore missed history.

The graph supplies the served source namespace and output stream, and the
subscriber's requested node and relation labels. The shared `Selection`
declares the same `ElementIdentity` as the source: both must configure equal
resources, namespace scope, selectors, mapping options and nonsecret
connection settings. Secret kubeconfig contents and credentials are excluded.
Implicit default connectivity and the client's default namespace still
require the same external environment; configuration identity cannot prove
the identity of the external cluster or secret contents.

## Selection and mapping

Configure arbitrary `apiVersion`/`kind` pairs, including installed CRDs.
Discovery resolves each requested kind's plural and scope. Namespaced kinds
use the client's default namespace, an explicit namespace list, or every
namespace. Cluster-scoped kinds ignore namespace bounds. Kubernetes label
and field selectors apply to every list. The service account needs API
discovery and `list` permission for the selected resources and scope; this
provider does not require `watch`.

Nodes are labelled with their kind and use `<lowercase-kind>:<uid>` IDs.
Optional `OWNS` relations connect owners to children, with IDs
`owns:<owner-uid>:<child-uid>`, only when the owner's kind is configured.
Property mapping, annotation exclusion, IDs and relation directions come
from `drasi-kubernetes-common`, exactly as for the source.

Requested labels narrow the configured selection before discovery or lists.
Requesting only `OWNS` reads configured children but emits no nodes.
An absent label restriction means all configured labels; an empty node or
relation restriction means none of that element type.

## Connection and lifecycle

`connection` supports kube-client inference, mounted ServiceAccount-only
authentication, or explicit kubeconfig path/context/secret content. Client
creation occurs only when a snapshot is read. Current bootstrap SDK hooks
do not supply activation credentials: the provider passes `None` to
`ClientProvider::client`. An identity provider's source credentials are not
reused or fetched through a workaround.

Each session owns one SDK `SnapshotWorker` and a bounded output channel.
Dropping its stream cancels only that run. `stop` cancels and joins the
worker, retaining ownership on a cleanup timeout; retry `stop` until it
succeeds before reuse. Stale streams cannot read or join a later run.

Connection and backpressure count toward the whole-snapshot deadline.
Every client request, response size, emitted element, page count and API-call
count is bounded. An API error (including an expired continue token),
invalid object, exceeded bound or deadline fails the stream, never silently
truncates it. This provider does not retry failed calls or restart lists
after emitting partial results; stop and restart the entire session. A supplied
client may retry internally (kube-client enables this by default for
429/503/504): `maxApiCalls` bounds client calls, not middleware's wire
attempts. Those retries remain inside the per-call and whole-read deadlines.

See [CONFIGURATION.md](CONFIGURATION.md) for all settings and
[DESIGN.md](DESIGN.md) for ownership and failure details.

## Validation

Unit tests use `drasi-kubernetes-common::testing`'s in-process API: no
cluster, kubeconfig or container is required. They run
`BootstrapConformance` on current-thread and multithread Tokio runtimes.

```sh
cargo test --locked -p drasi-bootstrap-provider-kubernetes
cargo test --locked -p drasi-bootstrap-provider-kubernetes --features dynamic-plugin
```
