# Kubernetes Source

`drasi-source-kubernetes` provides `drasi.source/kubernetes`. It lists and
watches arbitrary discoverable Kubernetes kinds, including CRDs, and emits
graph changes on `out`. It works in any DrasiLib host; no Kubernetes Worker,
Drasi CRD or controller is required.

Use the shared `kubeconfig` connection mode with an explicit context for a
local application, or `inCluster` with a least-privilege ServiceAccount in
a Pod. The default mode uses kube-client inference. See
[configuration](CONFIGURATION.md), [design](DESIGN.md) and the
[Kubernetes example](../../../examples/lib/kubernetes-getting-started/README.md).

Register `drasi_source_kubernetes::plugin()?` statically through the Host
SDK, or build the same factory as a library:

```sh
cargo build --locked -p drasi-source-kubernetes --features dynamic-plugin
```

The source serves its own **current-view snapshot**, atomically ordered
with its committed output. Default input initialization includes objects
already present when the graph starts and when a subscriber attaches later.
Readers wait until every initial list and deletion reconciliation commits.
The output identity and view are **volatile**: no replay or durable restart
recovery is offered. The standalone
[`kubernetes-snapshot`](../../bootstrap-providers/kubernetes/README.md)
provider shares its object mapping, but establishes no boundary between a
snapshot and concurrent changes; it is not needed to initialize this source.

**Large initial lists:** Core captures a bounded live suffix while waiting
for an initial snapshot (by default 1024 envelopes or 16 MiB). A large initial
list can exhaust that window before the source's full view is ready. The
subscriber's start then fails as retryable, and the next start reads a new
snapshot and cut within the same bounds. Declare `recovery: autoReset` on a
volatile query that reads this source so it may load again; a host that
reconciles then converges. The example's 4097-object test qualifies this.
