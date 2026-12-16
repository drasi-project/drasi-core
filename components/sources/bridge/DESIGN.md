# Bridge source: design

`drasi.source/bridge` is the receiving endpoint of an inter-instance bridge:
it admits the graph changes a `drasi.reaction/bridge` in another DrasiLib
instance sends, and emits them on `out` unchanged. The link protocol,
transports, limits and recovery state are shared with the reaction in
[`drasi-bridge-common`](../../bridge-common/README.md); this document covers
what the source does with them. The fields are in
[CONFIGURATION.md](CONFIGURATION.md), and the rules it follows are the
[source standard](../STANDARD.md).

## Purpose and scope

The source connects two complete instances, one link per source. It is not
remote component execution and supervises no process. It reads only what
its peer sends.

## Architecture

| Part | File | What it does |
|---|---|---|
| `BridgeSourceFactory` | `src/lib.rs` | Publishes the kind, the shared schema (`drasi_bridge_common::definition`), the `source_admission` service and the output snapshot; declares the profile's claims; builds the source |
| `BridgeSource` | `src/component.rs` | The lifecycle hooks, `next`, the output snapshot and the link status |
| `Receiver`, `Listener`, `StartingState` | `drasi-bridge-common` | The receiver protocol on its data and control lanes, the transports, and the producer's current contents |

Each activation binds two listeners, data and control, at different
addresses, and runs one I/O worker for each. A full data queue cannot block
receipts, status or the seal and drain controls on the control lane.

## Profiles and admission

The profile is not configured: the source is **durable** exactly when its
`admission` journal is bound (`DeclareRequest::bound("admission")` in
`declare`, `ServiceBindings::admission` in `create`), and **volatile**
otherwise.

- **Volatile.** Admitted frames go into a bounded queue
  (`limits.queueCapacity`) that `next` drains. Success means acceptance into
  that queue; Stop, a failure or a new object can lose queued work. The link
  also carries the producer's current contents, which the source serves as
  its output snapshot.
- **Durable.** Frames are admitted through `HostAdmission` into the Host's
  admission journal, together with their receipt, and survive a process
  restart. The graph does not call `next`.

There is one outstanding envelope per link; the sender sends the next only
after the receipt of the previous one. A lost acknowledgement is resolved
through the receipt lane, never by treating a disconnect as exhaustion.

## Data mapping

Records, schema, sequences, source timestamps and positions, annotations,
context and lineage cross the wire unchanged (`BinaryEnvelopeCodec`).
Records keep the namespace they arrive with
(`RecordNamespace::FromInput`); `namespace.sourcePrefixes` bounds which
namespaces the link may carry. Local output gets the source's own stream,
an increasing sequence and the source's producer identity.

## Ordering, numbering and recovery

Output follows admission order. A volatile receiver numbers its outputs in
a new incarnation for each activation: the first of the block the Host
assigned the object (`StartContext::output_incarnation`), then the
following ones, at most `INCARNATION_BLOCK` per object, after which Start
fails and the source must be recreated. Positions of the starting state
continue after the last output of the port (`output_sequence_floors`). A
durable link publishes under its journal's identity and resumes from the
journal after a restart.

## Starting state

On a volatile link the sender begins each session with the producer's
current contents, and the receiver keeps them current with every change it
admits. The source serves them as its output snapshot (`CurrentContents`,
`Capabilities::output_snapshots`, claim `startingState`) at the position of
its last output. A subscriber that asks before any session said what it
carries waits; while the source is stopped it is told the snapshot is not
ready. A durable link carries no starting state and refuses the snapshot.

## Owned and borrowed state

The source owns no state outside the Host. The durable admission journal and
its receipts belong to the Host, which erases them on an erasing disposal;
the source declares no `erases_owned_state`, and its `dispose` is a no-op
for both intents.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: the configuration parser validated the TLS recipe. |
| `start` | Refuses a Start while workers are still owned. Resolves the TLS recipe (reads its key files), binds both listeners inside the operation's deadline and cancellation, creates the volatile queue, takes the incarnation, and spawns the two workers. A worker failure is reported once: through `next` on a volatile link, through `HostAdmission::report_failure` on a durable one. |
| `pause` | Refuses new data with a retryable `Busy` and waits, within the deadline, until no admission is in flight; receipts and control stay live, and admitted frames stay queued or journalled. A Pause that expires or is cancelled resumes admission. |
| `resume` | Accepts data again. |
| `next` | Volatile only: the next queued envelope, or the workers' failure. A durable source is driven through admission. |
| `stop` | `Drain` stops taking connections and frames, lets the admission in flight complete and its receipt be written, then ends the workers; `Abort` cancels them at once. Either joins both workers within the deadline, bounded by `limits.timeoutMs`, then ends the starting state. Workers still running at the deadline stay owned and the Stop is retryable. |
| `dispose` | Nothing: the source owns no state. |

## Management

The source exports no management: every change builds a new endpoint. The
link-contract fields are `state` (they must agree with the peer, and a new
contract is a new link); `transport`, `tls` and `limits` are `runtime`; the
derived `stream`, `receiverInstance` and `receiverEndpoint` enter no
fingerprint.

## Security

Local transports (Unix sockets, named pipes) rely on the file system's
permissions. The network transport is mutual TLS with a pinned peer
certificate (`tls`, role `server`); there is no plaintext network
transport. Every frame is checked against the link contract and its limits
before it is admitted.

## Failure model

- A listener that cannot bind fails Start.
- A worker failure or panic ends the activation and is reported once.
- A full volatile queue answers `Busy`; the sender retries within its own
  budget.
- A disconnect, timeout or end of stream is unknown acceptance, resolved by
  the receipt lane; it never ends the output.
- A contract mismatch (identities, schema, namespace, delivery) refuses the
  sender's hello.

## Observability

`BridgeSource::status` returns the link's `LinkStatus` (connection
generation, whether a control connection is up, whether a data request is
in flight or its acceptance unknown, the accepted count, and whether the
source is stopping) to an embedding program. The source itself logs nothing.

## Limitations

- Start does not wait for the admission channel to become active.
- Accept and handshake failures are not logged, and the link status is not
  published through the Host.
- One link per source; one outstanding envelope per link.
