# Bridge: configuration

The bridge source (`drasi.source/bridge`) admits the graph changes a bridge
reaction (`drasi.reaction/bridge`) in another DrasiLib instance sends over a
Unix socket, a named pipe or mutual TLS, and emits them on `out` unchanged.
DrasiLib writes the configuration of the pairs it generates for an isolation
boundary; an author writes it only for a pair that links separately hosted
instances. The link contract is in the [README](README.md), and the
guarantees in [DESIGN.md](DESIGN.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.source/bridge` | `1` | `1` | `out` (`drasi.graph-change`) |
| `drasi.reaction/bridge` | `1` | `1` | `in` (`drasi.graph-change`) |

## Fields

One object; keys are camelCase at every level and an unknown key at any level
is refused. Both endpoints of a link share the *link contract* fields (marked
**link**); they must agree. The **Change** column gives each field's change
mark ([change marks](../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

### Source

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

### Reaction

The reaction has no `stream`: it sends the stream of its one input.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `linkId`, `receiverInstance`, `receiverEndpoint`, `peerStream`, `delivery`, `namespace` | as the source's | required | state | **Link.** `receiverEndpoint` is the bridge source's component UUID; `peerStream` is its output stream |
| `senderInstance` | string, derived | this instance | — | **Link.** DrasiLib fills it with the instance ID |
| `senderEndpoint` | string, derived | this component | — | **Link.** DrasiLib fills it with the component's UUID |
| `profile` | `volatile` or `durable` | required | state | The receiver's profile: its bounded queue, or its admission journal and this sender's mapping file |
| `mappingDirectory` | string | none | state | Directory of the sender's mapping file; required exactly for `durable` |
| `limits` | object | as the source's | state | [Limits](#limits) |
| `transport` | object | required | runtime | [Transport](#transport) |
| `tls` | `bridgeTls` recipe | none | runtime | As the source's, with `role: client`; required exactly for the `tls` transport |
| `onPermanentFailure` | `stall` or `skip` | `stall` | runtime | What the graph does with an input the receiver can never accept |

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

DrasiLib generates its pairs with `retryBudgetMs: 2000`, so a sender stopped
while its receiver is gone waits at most that long.

## Example

Two separately hosted instances, `plant` and `analysis`, linked durably:

```yaml
# plant
reactions:
  to-analysis:
    kind: drasi.reaction/bridge
    id: 6f1c0d7e-2b1a-4c55-9a43-1f0e8b7d2c11
    inputs: [orders]
    config:
      linkId: plant-to-analysis
      receiverInstance: analysis
      receiverEndpoint: 0b6a3f2e-8c4d-4e1f-b9a7-5d2c3e4f6a10
      peerStream: from-plant/out
      delivery: events
      namespace: {version: 1, sourcePrefixes: [plant/]}
      profile: durable
      mappingDirectory: state/bridge
      transport: {kind: unix, dataPath: run/analysis-data.sock, controlPath: run/analysis-control.sock}
```

```yaml
# analysis
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  from-plant:
    kind: drasi.source/bridge
    id: 0b6a3f2e-8c4d-4e1f-b9a7-5d2c3e4f6a10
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
| `drasi.reaction/bridge` | none | `persistence` (the durable mapping file) | `exactlyOnceDelivery` of its input; `stableComponentIds` | — | none |

A volatile link's output gives a snapshot of the contents the link carries; a
durable link's snapshot is refused. A durable sender keys its mapping on the
producer's durable identity, so a volatile or unidentified producer is
refused when the edge binds. A volatile sender claims nothing and receives
its producer's current contents at each start. A durable sender owns state it
can list for orphan pruning.
