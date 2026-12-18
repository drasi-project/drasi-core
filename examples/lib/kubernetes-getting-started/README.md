# Follow Kubernetes resources

This standalone application registers the Kubernetes source, Kubernetes
snapshot provider, Continuous Query, log Reaction and dashboard Reaction
with the Host SDK. Its graph uses the source's own current-view snapshot,
not the independent snapshot provider. No Drasi Worker, CRDs or controller
are needed.

The source lists labelled ConfigMaps in `drasi-plugin-demo`. A query exposes
their names and data; the dashboard initializes its bounded view from that
query's output snapshot and follows subsequent changes.

## Run and change something

Use an existing cluster and an explicit, trusted kubeconfig and context.
Run these commands from the Core repository root. They do not switch
kubectl's global context or create a cluster.

```sh
export DRASI_KUBECONFIG=/absolute/path/to/kubeconfig
export DRASI_KUBERNETES_CONTEXT=your-context
kc() {
  kubectl --kubeconfig "$DRASI_KUBECONFIG" --context "$DRASI_KUBERNETES_CONTEXT" "$@"
}
kc create namespace drasi-plugin-demo --dry-run=client -o yaml | kc apply -f -
kc apply -f - <<'YAML'
apiVersion: v1
kind: ConfigMap
metadata:
  name: settings
  namespace: drasi-plugin-demo
  labels:
    app: drasi-plugin-demo
data:
  greeting: hello
YAML
cargo run --locked --manifest-path examples/lib/kubernetes-getting-started/Cargo.toml -- \
  examples/lib/kubernetes-getting-started/kubernetes.yaml
```

Open <http://127.0.0.1:8080/> and select **Settings**. The table contains the
ConfigMap created before the application started. In another terminal,
define the same `kc` function and environment, then make changes:

```sh
kc -n drasi-plugin-demo patch configmap settings --type merge \
  -p '{"data":{"greeting":"goodbye"}}'
kc -n drasi-plugin-demo delete configmap settings
```

Observe the replacement and deletion in the log output and browser table.
Ctrl-C awaits graph shutdown and closes the watches and HTTP listener.
Delete the namespace only if you created it solely for this exercise and
it contains no other work.

## Connectivity and permissions

The sample uses `connection.mode: kubeconfig`, an explicit path and context.
For a Pod, use `connection: {mode: inCluster}` and a dedicated
ServiceAccount. Grant that account only `list` and `watch` on `configmaps`
with a namespaced Role and RoleBinding in `drasi-plugin-demo`; Kubernetes'
normal authenticated discovery access is also required. The source needs
no create, update or delete permissions. The interactive commands above
use your own development credentials to cause changes.

The listener is loopback-only by default. Before exposing it, configure
the dashboard's authentication, allowed origins and TLS settings; do not
publish it as an unauthenticated external Service. See the
[source configuration](../../../components/sources/kubernetes/CONFIGURATION.md)
and [dashboard configuration](../../../components/reactions/dashboard/CONFIGURATION.md).

## Initialization and recovery

Leave the query at default `bootstrap: inputs`. The source waits until all
initial lists and removal reconciliation commit before serving a coherent
current-view snapshot. The graph binds the live pipe first and suppresses
buffered changes through that snapshot's exact output cursor. The same
protocol initializes a query attached after the source is running.

The source identity, current view and queue are volatile. Relists reconcile
the current cluster state, including deletions, but cannot replay missed
history. Persistent subscribers requiring restartable input are not
supported. Multiple resource kinds and namespaces do not share a
transactional Kubernetes snapshot. The standalone
`drasi.bootstrap-provider/kubernetes-snapshot` remains available for
independent, bounded reads with quiescent writers; it is not a coordinated
handover for this source.

Core captures only a bounded live suffix while taking the initial snapshot
(default 1024 envelopes / 16 MiB). A large initial list can overflow this
window before the full view is ready. The subscriber's start then fails as
retryable; reconciliation starts it again, which reads a new snapshot and cut
within the same bounds. No partial view is exposed. Reloading a volatile
model whose first load already began requires `recovery: autoReset`, which
the example's query declares: the source's current view rebuilds it. A host
that reconciles, such as a managed host calling `reconcile_desired_state`,
converges.

## Qualification

```sh
cargo test --locked --manifest-path examples/lib/kubernetes-getting-started/Cargo.toml
cargo build --locked -p drasi-source-kubernetes \
  -p drasi-bootstrap-provider-kubernetes -p drasi-reaction-dashboard \
  --features dynamic-plugin
```

Tests use an in-process Kubernetes API and explicit temporary kubeconfig.
They cover initial existing objects, late query attachment, updates,
deletions, dashboard aliases and awaited shutdown on both Tokio runtime
flavors. Source lifecycle tests separately exercise atomic snapshot/tail
cuts during concurrent updates, RBAC failures, CRDs, relists and owner
relations. These checks do not qualify a real cluster.

The executable accepts a trusted plugin directory as its second argument.
That mode loads the three migrated libraries through the plugin ABI and
links the query and log plugins statically. The ignored loaded-library
tests require rebuilt libraries and `DRASI_KUBERNETES_PLUGIN_DIR`; a
successful build alone does not qualify loading or runtime behavior.

The large-selection test creates 4097 pre-existing objects against the fake
API. Its first start overflows the live suffix; it then reconciles until the
dashboard shows the complete count:

```sh
cargo test --locked --manifest-path examples/lib/kubernetes-getting-started/Cargo.toml \
  initial_state_larger_than_output_and_live_pipe_buffers
```
