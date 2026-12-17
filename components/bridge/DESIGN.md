# Bridge: design

The bridge carries graph changes between two DrasiLib instances: a bridge
reaction (`drasi.reaction/bridge`) beside the producer sends them, and a
bridge source (`drasi.source/bridge`) beside the subscriber admits them and
emits them unchanged. DrasiLib uses it to protect itself from the components
it runs: an isolation group runs in a child instance in its own process, and
every connection that crosses that boundary is a generated bridge pair. A
crash, a hang or a restart of the child must never corrupt the parent, lose
track of what was admitted, or leave a process or socket behind.

This document states what the bridge guarantees, how it manages the link to
the other process, and how it fails and recovers. The settings are in
[CONFIGURATION.md](CONFIGURATION.md); the wire contract (framing, namespaces,
limits, transports and cuts) is in the [README](README.md).

## Internal infrastructure, not a plugin

The bridge is part of DrasiLib's hosting infrastructure. Hosts link it
statically (`drasi_bridge::built_in`); it is never built, published or loaded
as a plugin library, and the plugin standards (`components/*/STANDARD.md`)
and their conformance kits do not govern it. Those standards make every
source and reaction behave alike for the graph. The bridge's job is
different: it is the one component that sits on a process boundary, so its
rule is to be reliable at that boundary, even where that means behaving
unlike an ordinary reaction or source:

- The reaction retries an attempt itself, within a time budget, instead of
  making one attempt per `handle`, so that a child that restarts or pauses
  briefly delays its input rather than failing it.
- Seal, drain and receipt lookup run on the link's own control lane, not
  through a Host resource, so a supervisor can cut a link whatever the state
  of the graph on either side.
- DrasiLib writes the configuration of a generated pair, including both
  instance identities and the socket paths; an author never writes it.

The endpoints still implement the SDK's component contract
(`PluginSource`, `PluginReaction`), because that is how the Host drives,
pauses, stops and disposes any component, and the bridge relies on that
contract for its own lifecycle: owned workers, deadlines and cancellation.
Its tests are its own (below).

## Parts

| Part | Module | What it does |
|---|---|---|
| `BridgeSourceFactory`, `BridgeSource` | `source.rs`, `source/component.rs` | The receiving endpoint: binds the data and control listeners, admits into the queue or the journal, serves the starting state |
| `BridgeReactionFactory`, `BridgeReaction`, `keep` | `reaction.rs`, `reaction/component.rs` | The sending endpoint: the link, its retry loop, the link keeper, the sender mapping |
| `Receiver`, `Observations` | `receiver.rs` | The receiver protocol on both lanes: sessions, generations, admission, receipts, seal and drain |
| `Client`, `BridgeControl` | `client.rs` | The sender's connections and its read-only control lane |
| `SenderState`, `MappingFile` | `state.rs` | The durable sender mapping and its lock |
| `Listener`, `TlsResource` | `transport.rs` | Unix sockets, named pipes and mutual TLS |
| `PortableEnvelopeCodec`, `payload`, `protocol` | `codec.rs`, `payload.rs`, `protocol.rs` | Bounded framing and validation |
| `StartingState` | `starting_state.rs` | The producer's current contents a volatile link carries |
| `BridgeConfig`, `definition` | `config.rs`, `definition.rs` | The configuration, its schema and the endpoints' declarations |
| `BridgeEndpointControl` | `endpoint_control.rs` | A supervisor's observing connection to a link: seal, sealed cut, drain status |

## Processes and links

The [instance host](../instance-host/README.md) owns the processes; the
bridge owns the links between them. The two meet at these points:

1. **Placement.** DrasiLib compiles the whole definition in the parent and
   generates a pair for each connection that crosses a boundary: the
   reaction beside the producer, the source beside the subscriber, both with
   the subscriber as their origin, so they keep their IDs while the
   subscriber keeps the input. Each pair is a volatile Unix-socket link
   whose relative socket paths are placed under the parent's temporary
   directory and marked with the group of the source that binds them, so a
   link that moves to another child never meets the socket of the child it
   leaves.
2. **Start.** The parent launches each child, waits until it reports ready,
   and sends it its share. Before a child that runs nothing yet applies its
   share, the parent removes what an earlier process of that child left at
   the socket paths its bridge sources bind. A bridge source binds its listeners at Start; a
   bridge reaction opens nothing until its first delivery or link check, so
   the two ends may start in either order.
3. **Change.** A change that removes a pair or moves its source keeps the
   old source running until the reaction that sends to it has drained its
   input: the children take that transitional state first, the parent then
   takes the new one, and the children last.
4. **Crash.** When a child exits unexpectedly, its components are reported
   failed in the parent's status and the supervisor starts it again (100 ms
   backoff, doubling to 5 s while it fails to become ready) and sends its
   share again. Each end of a volatile link carries on after the other
   starts again (below). When the parent dies, every child's lifetime pipe
   closes and its watchdog ends its process group.
5. **Stop.** A composition stop first stops the generated reactions that
   send into children, then stops the children (each recursively, child
   first), then shuts the parent down, so nothing the parent sends is left
   without a receiver and the children's bridges into the parent deliver
   until the children stop. Authored links take explicit cuts
   (`stopStages`): the sender's host seals the receiver on its control lane
   and the receiver's host waits until the sealed cut has drained.

## The link

### Lanes, sessions and generations

Each source activation binds two listeners at different addresses, data
and control, and runs one owned worker for each. A full data queue cannot
block a receipt, a status request or a seal. There is one active data
connection and at most two control connections, which allows a fenced
reconnection. A failed accept is paced and retried; it never ends the
listener.

Every connection carries a receiver-issued generation. Reconnecting
invalidates the older connections: an operation admitted on an old
generation can still commit, but it cannot report success on its
replacement and is resolved by its original session and sequence. A sender
sends one envelope at a time and the next only after the previous one's
receipt. A disconnect, a timeout or an end of stream means *acceptance
unknown*, never the end of the output and never a rollback.

Each source activation is a new receiver incarnation. A volatile source
numbers its outputs in a new producer incarnation each time (the next of the
block the Host reserved for it; Start fails once the block is used, and the
source must be recreated), and the positions of its starting state continue
after the last output of its port.

### Sender: the retry loop

`handle` sends its input as one admission and returns once the receiver's
receipt proves it. Within one `handle`, the reaction connects (or reuses its
connection), checks the receiver's progress against its own, sends the
producer's current contents to a new session, prepares the mapping, then asks
for a receipt of the sequence before it sends, so a lost acknowledgement is
answered without a second admission. Any failure invalidates the connection,
so delayed bytes of the old one can never be taken for a new answer; even a
`Busy` reconnects.

A retryable failure is retried with jittered exponential backoff: the first
wait is a random time between half and all of `retryDelayMs`, each later one
doubles that ceiling up to 5 s, and no retry starts once the next wait would
pass `retryBudgetMs` from the first attempt. When the budget runs out the
input fails as a transient delivery failure and the graph retries it later.
DrasiLib generates its pairs with a 2 s budget, which keeps the removal of a
link within the instance's cleanup deadline whichever end goes first; an
authored link defaults to 120 s. The Host dropping `handle` (an aborting Stop
or its deadline) ends a retry wait at once; a draining Stop waits at most for
the rest of the budget.

### Sender: the link keeper

One worker per activation (`keep`, spawned with `spawn_component_worker`)
checks the idle link every 250 ms, and at once when the starting state is
complete or the reaction resumes. A receiver that started again therefore
gets the producer's current contents without waiting for a change, so its
subscribers can start. The keeper skips a check while a delivery holds the
link and while the reaction is paused, and logs a failed check at debug
level; a failed check never fails the reaction.

### Receiver: admission, pause and stop

- **Pause** refuses new data with a retryable `Busy` and returns once no
  admission is in flight; receipts and control stay live, and what was
  admitted stays queued or journalled. A Pause that expires or is cancelled
  reopens admission.
- **Stop with `Drain`** takes no new connection or frame, lets the admission
  in flight complete and its receipt be written, and lets the workers end by
  themselves. **Stop with `Abort`** cancels the workers at once. Either joins
  both workers within the Stop deadline, bounded by `timeoutMs`; workers
  still running at the deadline stay owned and the Stop fails as retryable,
  so a retried Stop finishes the join. The starting state ends after the
  join, so a Drain's last admission is part of it.
- **A worker failure or panic** is reported once: through `next` on a
  volatile link, through `HostAdmission::report_failure` on a durable one.

## Failures

The reaction classifies each failure by its `ErrorCode`:

| Failure | Codes | What happens |
|---|---|---|
| Transient | `Busy`, `Closed`, `AcceptanceUnknown`, `StaleGeneration` and the other retryable codes | Retried within the budget, then a transient delivery failure the graph retries |
| The receiver started again (volatile) | `StateLost` | The sender forgets the link, opens a new one and retries; what was in flight is lost |
| The receiver can never accept this input | `Invalid`, `Incompatible` | A permanent delivery failure, under `onPermanentFailure` (`stall` or `skip`) |
| Lost, conflicting or expired link state (durable) | `StateLost`, a conflicting or expired mapping | A terminal lifecycle error: no retry of this input can repair it, so the node fails and nothing is admitted twice |

On the receiving side, a listener that cannot bind fails Start; a peer whose
hello disagrees with the link contract (identities, schema, namespace,
delivery, limits) is refused; a malformed frame or a stale connection ends
that connection and never the receiver or its control lane.

## Recovery

**Volatile link.** Success means acceptance into the receiver's bounded
queue. A Stop, a crash or a recreation of either end loses what was queued
or in flight, and neither end keeps the link: a sender whose receiver
started again opens a new link, and a receiver reached by a sender without a
session opens a new session whose positions continue its outputs. The link
carries the producer's current contents, so nothing a subscriber needs is
lost with it: each session begins with them, and when new contents complete
while the receiver held earlier ones (the sender started again), the source
emits their difference as one change. A subscriber therefore starts, or
carries on, from its producer's contents as they are then, with no gap and
no duplicate against the changes that follow.

**Durable link.** Success means the receiver's admission journal committed
the envelope and its retry receipt in one transaction, which survives a
process restart. Before the first transmission of each input, the sender
saves its mapping: the receiver session, the consecutive client sequence,
the input's canonical identity and the exact first-admission frame, in a
file it owns under `mappingDirectory`. The file is replaced atomically (a
synced temporary file, a rename, a synced directory), a failed write leaves
the previous record, and an exclusive lock refuses a second sender while the
reaction is started. A replayed input therefore resolves to the same
receiver sequence and the same bytes, and is never admitted twice; a lost
acknowledgement is resolved through the receipt lane. The upstream input
stays retained until the receipt is saved. Missing sender state with
existing receiver history, a changed receiver incarnation, an older receipt,
a client gap, a changed producer identity or a changed saved configuration
fails the link explicitly: the bridge never converts an expired receipt into
new input, retires a session, deletes state or downgrades a link by itself.

## Guarantees

| The bridge guarantees | It does not guarantee |
|---|---|
| An input reported `Handled` was admitted by the receiver: into its queue (volatile) or its journal with its receipt (durable) | That the receiving graph processed it, an external effect happened, or a composition drained |
| A durable input is admitted at most once, whatever crashes, disconnects or replays happen | Delivery across the loss of the receiver's journal or the sender's mapping: that fails the link |
| A volatile subscriber starts from its producer's current contents and follows its changes, after either end starts again | Anything in flight on a volatile link when a process stops |
| Every worker is owned and joined; a Stop that cannot join keeps it and is retryable | Kernel-level isolation: process supervision is not a sandbox |
| Bounded memory per link: frame, value, queue and control sizes are limits that refuse, never grow | Windows qualification of the named-pipe transport |
| A child's replacement never binds over a live socket: the parent removes a crashed child's paths only before its replacement runs anything | Ownership of a remote peer: a network failure never authorizes a duplicate replacement |

## Resources

I/O workers are spawned as owned component workers and joined through
`join_owned_worker_gracefully`; cancellation and timeouts never discard an
unjoined handle. The bridge creates no Tokio runtime, process or permanent
background server. Unix sockets are owner-only and their peer must have the
owner's UID; existing paths are never unlinked at Start, and cleanup removes
only the inode the endpoint owns. The network transport is mutual TLS with a
pinned peer certificate; there is no plaintext network transport. Key files
are read at Start and never written to configuration or diagnostics.

## Tests

- `src/source/tests.rs` and `src/reaction/tests/`: declarations, claims,
  refusals and change classes of both kinds; the sender's lifecycle without
  a receiver, its pre-cancelled Start and its erasing disposal; the
  owned-state inventory.
- `tests/bridge/` (one binary): the codec's bounds and validation; links
  between two DrasiLib instances for each portable schema; durable links
  with real acknowledged pipes and complete transactions; a full volatile
  queue with live receipts and control; a volatile link carrying on after
  either end starts again and carrying the producer's current contents; a
  lost acknowledgement and a two-sided reopen resolving the persisted
  mapping; state loss never creating fresh input; malformed peers and stale
  connections; a paused receiver; a receiver paused within and beyond the
  retry budget; a Stop after a `handle` dropped in its retry wait; the
  mapping file, its lock and its erasure; sealed volatile and durable cuts;
  mutual TLS and the receiver's observing identity.
- `drasi-instance-host`'s `processes` tests: data crossing isolation
  boundaries through moves and child crashes, starting state in both
  directions, rebuilds cascading across a boundary, a crashed child
  restarted and sent its share again, and bidirectional data draining
  through cuts before the processes exit. Its `network` tests run mutual
  TLS between a macOS host and a Linux VM.

## Limitations

- Start does not wait for the receiving admission journal to become active.
- Accept and handshake failures are not logged, and the link status is
  readable only by an embedding program (`BridgeSource::status`,
  `BridgeReaction::control`), not through the Host.
- One link per source and one outstanding envelope per link.
- Generated links are volatile: a connection across an isolation boundary
  whose pipe asks for durable delivery is refused.
