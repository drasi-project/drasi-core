# Bridge source: configuration

`drasi-source-bridge` is the receiving endpoint of an inter-instance bridge:
it admits the graph changes a `drasi.reaction/bridge` in another DrasiLib
instance sends over a Unix socket, a named pipe or mutual TLS, and emits them
on `out` unchanged. The link contract is in the
[shared bridge contract](../../bridge-common/README.md); what the source does
is in the [README](README.md); the checklist it meets is the
[source standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.source/bridge` | `1` | `1` | `out` (`drasi.graph-change`) |

## Fields

One object; keys are camelCase at every level and an unknown key at any level
is refused. Both endpoints of a link share the *link contract* fields (marked
**link**); they must agree. The **Change** column gives each field's change
mark ([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `linkId` | string | required | state | **Link.** Identifier of the link |
| `senderInstance` | string | required | state | **Link.** Instance ID of the sending instance |
| `receiverInstance` | string, derived | this instance | — | **Link.** DrasiLib fills it with the instance ID |
| `senderEndpoint` | string | required | state | **Link.** Component UUID of the bridge reaction |
| `receiverEndpoint` | string, derived | this component | — | **Link.** DrasiLib fills it with the component's UUID |
| `stream` | string, derived | the `out` stream | — | This endpoint's output stream |
| `peerStream` | string | required | state | **Link.** The reaction's input stream |
| `delivery` | `events` or `completeTransactions` | required | state | **Link.** `completeTransactions` requires a current complete-transaction marker on every frame |
| `namespace` | `{version: 1, sourcePrefixes: [...]}` | required | state | **Link.** The element namespaces the link may carry: at most 16 prefixes, at least one |
| `transport` | object | required | runtime | How the endpoints connect, below |
| `tls` | `bridgeTls` recipe | none | runtime | Mutual-TLS identity, required exactly for the `tls` transport: `kind`, `version`, `role` (`server` here), `trustRoots`, `certificateChain`, `privateKey`, `peerCertificateSha256`. Relative paths resolve against the working directory; key files are read at start |
| `limits` | object | below | runtime | Frame, value, queue, timeout and retry bounds |

The source has no `profile` setting: it is durable exactly when the
component's `admission` journal is bound, and volatile otherwise, admitting
frames into a bounded queue.

### `transport`

| `kind` | Fields |
|---|---|
| `unix` | `dataPath`, `controlPath` |
| `namedPipe` | `dataPipe`, `controlPipe` |
| `tls` | `dataAddress`, `controlAddress`, `serverName`. Mutual TLS with a pinned peer certificate; there is no plaintext network transport |

### `limits`

| Field | Default | Range |
|---|---|---|
| `maxEnvelopeBytes` | `1048576` | `1024..=4194304` |
| `maxOperations` | `1024` | `1..=4096` |
| `maxValues` | `65536` | `1..=131072` |
| `maxDepth` | `32` | `1..=32` |
| `maxLineage` | `32` | `1..=64` |
| `maxAnnotations` | `64` | `1..=128` |
| `queueCapacity` | `16` | `1..=128`; `queueCapacity × maxEnvelopeBytes` at most 64 MiB |
| `timeoutMs` | `5000` | `1..=60000` |
| `retryDelayMs` | `50` | `0..=5000`; the sender's first retry ceiling |
| `retryBudgetMs` | `120000` | `1..=3600000`; how long the sender retries one input |

## Example

```yaml
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  from-plant:
    kind: drasi.source/bridge
    admission: {storage: main, maxProducers: 1, receiptsPerProducer: 1}
    config:
      linkId: plant-to-analysis
      senderInstance: plant
      senderEndpoint: 6f1c0d7e-2b1a-4c55-9a43-1f0e8b7d2c11
      peerStream: plant/changes
      delivery: events
      namespace: {version: 1, sourcePrefixes: [plant/]}
      transport: {kind: unix, dataPath: run/analysis-data.sock, controlPath: run/analysis-control.sock}
```

## Capabilities

| Kind | Provides | May provide | May require | Record namespace | Services |
|---|---|---|---|---|---|
| `drasi.source/bridge` | volatile output identity | `persistence`; durable output identity, `restartableOutput`, `replay` and `startingState` on its output | `persistence` of the `admission` slot; `stableComponentIds` | from its input (the sender's) | `source_admission` |

A volatile link's output gives a snapshot of the contents the link carries;
a durable link's snapshot is refused.
