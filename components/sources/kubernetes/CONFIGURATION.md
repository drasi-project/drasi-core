# Kubernetes Source configuration

Kind: `drasi.source/kubernetes`. One graph-change output: `out`.

```yaml
sources:
  workloads:
    kind: drasi.source/kubernetes
    config:
      connection:
        mode: kubeconfig
        kubeconfigPath: /home/me/.kube/config
        context: development
      resources:
        - apiVersion: v1
          kind: Pod
        - apiVersion: apps/v1
          kind: ReplicaSet
      namespaces: [apps]
      includeOwnerRelations: true
      labelSelector: app=web
```

The graph supplies `stream`; authors do not set it in a definition. All
keys, including nested keys, are strict lowerCamelCase.

| Field | Default | Meaning |
|---|---|---|
| `resources` | required | Nonempty `{apiVersion, kind}` list. Discovery resolves plural and scope, including CRDs. Select each kind once; case-folded duplicates are refused. |
| `namespaces` | `[]` | Empty means the client's default namespace. Cluster-scoped kinds ignore it. |
| `allNamespaces` | `false` | Read namespaced kinds cluster-wide; mutually exclusive with nonempty `namespaces`. |
| `labelSelector` | absent | Kubernetes label selector, applied to lists and watches. |
| `fieldSelector` | absent | Kubernetes field selector; supported fields depend on the kind. |
| `includeOwnerRelations` | `false` | Include `OWNS` relations when the owner's kind is selected. |
| `excludeAnnotations` | last-applied configuration and leader annotations | Keys omitted from the `annotations` property. `[]` keeps all annotations. |
| `reconnectBudgetMs` | `30000` | Shared bounded reconnect policy, `0..600000`; zero disables retry after a transient failure. |
| `connection.mode` | `default` | `default` uses kube-client inference; `inCluster` uses only mounted ServiceAccount configuration; `kubeconfig` selects local configuration. |
| `connection.kubeconfigPath` | absent | File path, only in `kubeconfig` mode. |
| `connection.context` | current kubeconfig context | Explicit context, only in `kubeconfig` mode. Does not switch kubectl's global context. |
| `connection.kubeconfigContent` | absent | Secret kubeconfig YAML, only in `kubeconfig` mode; mutually exclusive with `kubeconfigPath`. Use a secret reference, not literal YAML. |
| `connection.server` | selected cluster endpoint | Override API server URL; required with a bound identity. Absolute HTTP(S), without user info, path or query. Use HTTPS for credentials. |

Selectors must be nonempty and at most 4096 bytes. Kubernetes validates
their syntax and supported fields. Namespace names must be valid DNS
labels. Unknown kinds and kinds without list/watch support fail explicitly.

Selection, mapping and nonsecret connection changes are state changes:
the graph builds a replacement and resets/rebuilds affected downstream
state. `reconnectBudgetMs` is runtime configuration. No live management
handler is advertised. Secrets and the derived stream are excluded from
fingerprints.

## Credentials and permissions

Kube-client owns kubeconfig authentication (including exec plugins) and
mounted ServiceAccount refresh. Trust only kubeconfig files and exec
plugins supplied by your cluster administrator. The plugin does not change
global configuration, accept invalid TLS certificates or fall back from an
explicit `inCluster` mode to a local kubeconfig.

A bound identity overrides selected authentication with token or client
certificate credentials. The factory obtains the endpoint without I/O from
`connection.server`. Credentials arrive at Start, stay activation-only and
are renewed through the Host's credential service before known token
expiry, on reconnect for unknown-expiry credentials, and periodically for
an open unknown-expiry watch. Username/password credentials are refused.
Keep CA trust in the selected kubeconfig or in-cluster configuration.

Grant discovery access to the selected API group/version endpoints and
`list`/`watch` on the selected resources. Use a Role and RoleBinding for
named namespaces, and a ClusterRole/ClusterRoleBinding only for
cluster-scoped or all-namespace reads. Startup verifies access before
spawning watches. No write permission is needed. Reading ConfigMaps or
custom resources can expose application data to downstream queries and
reactions; grant only what the application needs.

## Mapping and guarantees

Nodes are labelled with the case-sensitive kind and keyed by UID, not
name. Properties include `name`, `namespace`, `uid`, `resourceVersion`,
`generation`, creation/deletion timestamps, structured `labels` and
`annotations`, plus convenience fields for Pod, Deployment, ReplicaSet,
Node, Service, ConfigMap and Namespace. Other kinds expose `spec` and
`status` as JSON strings. Owner relations point from owner to owned object.

All changes for one object, including its relations, share an envelope.
Observation time supplies `effective_from`; Kubernetes resourceVersion is
an opaque reconciliation token, never a globally comparable ordering
position. See [DESIGN](DESIGN.md) for Stop/Start and relist limits.

The source provides `startingState` and `outputIdentity(volatile)` on
`out`. Leave a query's `bootstrap` at its default `inputs` (or set it
explicitly): the source-owned current-view snapshot includes already
listed objects, with an exact committed output cursor, before live input.
Late subscribers use the same path. Do not attach the standalone snapshot
provider for this purpose or set `initialState: false`. This is a volatile
observed view, not replayable history or a cross-kind Kubernetes transaction.

Core bounds the live suffix captured during initialization: the default
window holds 1024 envelopes or 16 MiB. The initial list itself emits
envelopes before the complete view becomes ready. If that traffic exhausts
the window, startup fails explicitly with a bootstrap live-suffix error;
there is no automatic rebind to a fresh cut. A 4097-object whole-graph
reproducer demonstrates this Core limitation. A partial list is never
returned as successful starting state.
