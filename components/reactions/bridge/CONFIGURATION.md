# Bridge reaction: configuration

`drasi-reaction-bridge` is the sending endpoint of an inter-instance bridge:
it sends the graph changes of its one input to a `drasi.source/bridge` in
another DrasiLib instance and completes each input once the receiver has
admitted it. The link contract is in the
[shared bridge contract](../../bridge-common/README.md); what the reaction
does is in the [README](README.md); the checklist it meets is the
[reaction standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.reaction/bridge` | `1` | `1` | `in` (`drasi.graph-change`) |

## Fields

One object; keys are camelCase at every level and an unknown key at any level
is refused. The link contract fields are those of the
[bridge source](../../sources/bridge/CONFIGURATION.md#fields) and must agree
with it. The reaction has no `stream`: it sends the stream of its one input.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `linkId`, `receiverInstance`, `receiverEndpoint`, `peerStream`, `delivery`, `namespace` | as the source's | required | state | **Link.** `receiverEndpoint` is the bridge source's component UUID; `peerStream` is its output stream |
| `senderInstance` | string, derived | this instance | — | **Link.** DrasiLib fills it with the instance ID |
| `senderEndpoint` | string, derived | this component | — | **Link.** DrasiLib fills it with the component's UUID |
| `profile` | `volatile` or `durable` | required | state | The receiver's profile: its bounded queue, or its admission journal and this sender's mapping file |
| `mappingDirectory` | string | none | state | Directory of the sender's mapping file; required exactly for `durable` |
| `limits` | object | as the source's | state | [Limits](../../sources/bridge/CONFIGURATION.md#limits) |
| `transport` | object | required | runtime | [Transport](../../sources/bridge/CONFIGURATION.md#transport) |
| `tls` | `bridgeTls` recipe | none | runtime | As the source's, with `role: client`; required exactly for the `tls` transport |
| `onPermanentFailure` | `stall` or `skip` | `stall` | runtime | What the graph does with an input the receiver can never accept ([delivery failures](../STANDARD.md#delivery-failures)) |

## Example

```yaml
sources:
  orders: {kind: drasi.source/sqlite-changes, config: {path: data/plant.db, tables: [orders]}}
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
      profile: volatile
      transport: {kind: unix, dataPath: run/analysis-data.sock, controlPath: run/analysis-control.sock}
```

## Capabilities

| Kind | Provides | May provide | May require | Inputs |
|---|---|---|---|---|
| `drasi.reaction/bridge` | none | `persistence` (the durable mapping file) | `exactlyOnceDelivery` of its input; `stableComponentIds` | one; a snapshot input when volatile |

A durable sender keys its mapping on the producer's durable identity, so a
volatile or unidentified producer is refused when the edge binds. A volatile
sender claims nothing and receives its producer's current contents at each
start. It owns state it can list for orphan pruning.
