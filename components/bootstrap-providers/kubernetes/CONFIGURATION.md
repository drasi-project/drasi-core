# Kubernetes snapshot configuration

Kind: `drasi.bootstrap-provider/kubernetes-snapshot`

Implementation version: `1`; configuration version: `1`.

The flat configuration object uses camelCase and rejects unknown keys,
including nested resource/connection keys. The graph supplies the source,
stream and requested labels; they are not configuration settings.

## Selection (shared with the source)

All selection settings have change class **state**.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `resources` | array of `{apiVersion: string, kind: string}` | required | Nonempty GVK selection; each kind occurs once. Supports installed CRDs. |
| `namespaces` | string array | `[]` | Explicit namespace list; empty uses the client's default namespace. |
| `allNamespaces` | boolean | `false` | Read namespaced objects cluster-wide; mutually exclusive with nonempty `namespaces`. |
| `labelSelector` | string | absent | Nonempty Kubernetes label selector, at most 4096 bytes. |
| `fieldSelector` | string | absent | Nonempty Kubernetes field selector, at most 4096 bytes; supported fields depend on the kind. |
| `includeOwnerRelations` | boolean | `false` | Emit `OWNS` for configured owner kinds. |
| `excludeAnnotations` | string array | the two keys below | Omit these keys from mapped annotations. |

Default excluded annotations:
`kubectl.kubernetes.io/last-applied-configuration` and
`control-plane.alpha.kubernetes.io/leader`.

`resources[].apiVersion` is `v1` for the core API, or a group/version such
as `apps/v1`. `resources[].kind` is the case-sensitive kind, such as `Pod`.
Cluster-scoped kinds ignore namespace settings. Requested subscriber labels
narrow, never expand, this selection.

## Connection (shared)

`connection` is an optional object. Its absent value is equivalent to `{}`.
The object and non-secret members have shared change class **state**;
secret values do not enter fingerprints.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `connection.mode` | `default` / `inCluster` / `kubeconfig` | `default` | Infer kube-client configuration, use mounted ServiceAccount only, or select kubeconfig. |
| `connection.kubeconfigPath` | string | absent | Local kubeconfig path; `kubeconfig` mode only. |
| `connection.context` | string | absent | Kubeconfig context; `kubeconfig` mode only. |
| `connection.kubeconfigContent` | secret string | absent | Kubeconfig YAML from a secret reference; `kubeconfig` mode only; mutually exclusive with path. |
| `connection.server` | HTTP(S) URL string | absent | Override API endpoint; no user info, path or query. |

Bootstrap sessions have **no activation-credential hook**. Authentication
comes from the selected kube-client connection configuration, not from an
identity-provider binding or credentials borrowed from a source. Client
configuration files and secrets are used only during the snapshot read.

## Snapshot bounds

All bounds have change class **runtime** and fail rather than truncate.

| Field | Type | Default | Accepted range and meaning |
|---|---|---|---|
| `pageSize` | integer | `500` | 1–10,000 objects requested per list page. |
| `maxPages` | integer | `10000` | 1–1,000,000 total list pages across all targets. |
| `maxApiCalls` | integer | `10000` | 1–1,000,000 discovery and list client calls combined; injected middleware retries are not counted separately. |
| `maxResponseBytes` | integer | `16777216` | 1–536,870,912 bytes for each discovery, list or error body. |
| `maxElementBytes` | integer | `1048576` | 1–536,870,912 serialized JSON bytes per graph element. |
| `maxDurationMs` | integer | `300000` | 1–86,400,000 ms for the whole read, including connection and backpressure. |
| `requestTimeoutMs` | integer | `30000` | 1–86,400,000 ms per API request, including response body. |
| `outputCapacity` | integer | `16` | 1–100,000 envelopes buffered ahead of the subscriber. |
| `shutdownTimeoutMs` | integer | `10000` | 1–86,400,000 ms for awaited worker cleanup. |

## Example

Provider entry in a graph's `bootstrapProviders` collection:

```yaml
bootstrapProviders:
  workloads-snapshot:
    kind: drasi.bootstrap-provider/kubernetes-snapshot
    config:
      connection:
        mode: inCluster
      resources:
        - apiVersion: v1
          kind: Pod
        - apiVersion: apps/v1
          kind: ReplicaSet
      namespaces: [apps]
      labelSelector: app=web
      includeOwnerRelations: true
      pageSize: 200
      maxDurationMs: 120000
```

Attach it through a bootstrap relation to the served source, or to a
single-source subscriber's bootstrap input. Configure the same selection,
mapping and connection on the source. Inferred connections and the default
namespace must resolve in the same external environment. The provider emits
on the stream supplied by that relation.

The Kubernetes source already provides a source-owned current-view snapshot
for default input initialization. Use that instead when following its live
output; this independent provider establishes no concurrent handover.

## Declared output

- Completion: **quiescent**; pairing: **none**.
- Source-progress binding: **none**; independent state: **true**.
- Namespace: **served source**; no watermarks or completion state.
- Element identity: `Selection::element_identity_for(&ConnectionConfig)` from
  `drasi-kubernetes-common` (scheme `drasi.kubernetes/objects-v1`); includes
  nonsecret connection fields, not secret kubeconfig contents or credentials.
- Independent lists are exact only with quiescent writers; there is no
  coordinated handover, timestamp-convergence guarantee or replay.
