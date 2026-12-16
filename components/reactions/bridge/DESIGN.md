# Bridge reaction: design

`drasi.reaction/bridge` is the sending endpoint of an inter-instance bridge
link. Each input becomes one admission at the receiving `drasi.source/bridge`.
The link protocol, transports, TLS and recovery state are shared with the
source in [`drasi-bridge-common`](../../bridge-common/README.md);
[CONFIGURATION.md](CONFIGURATION.md) lists the settings.

## Purpose and scope

The reaction carries one input connection unchanged to another instance. It
has no `stream` setting: it declares `binds_inputs` and sends the stream of
its one input. It does not decode or project changes; the receiver re-admits
the same graph records, patches and removals included.

| Piece | Location | Responsibility |
|---|---|---|
| `BridgeReactionFactory` | `src/lib.rs` | Metadata, declaration, construction, the owned-state inventory |
| `BridgeReaction`, `Link`, `keep` | `src/component.rs` | Lifecycle, delivery, the starting state and the link keeper |
| `BridgeConfig`, `SenderState`, `MappingFile`, `Client` | `drasi-bridge-common` | Configuration, the sender mapping, the link client |

## Profiles

`profile` is the receiver's profile.

- **Volatile.** The receiver keeps a bounded queue. The sender declares an
  unkeyed input and claims nothing. Its input is a snapshot input: at each
  Start it receives the producer's current contents
  (`SnapshotReader::replace_snapshot`, ended by `complete_starting_state`),
  keeps them current with every change the receiver takes, and sends them at
  the start of each receiver session, before any change
  ([starting state](../../bridge-common/README.md#starting-state)).
- **Durable.** The receiver keeps an admission journal and the sender a
  mapping file under `mappingDirectory`, saved before the first transmission
  of each input. The sender keys the mapping on the producer's durable
  identity, so it requires `exactlyOnceDelivery` of its input (a volatile or
  unidentified producer is refused when the edge binds), provides
  `persistence` (the file survives a restart) and requires
  `stableComponentIds` (the file is named after its instance, graph and
  component ID). Its input asks for no starting state
  (`with_upstream_initial_state(false)`) and refuses one. A replayed input
  resolves to the same receiver sequence and is never admitted twice.

## Delivery profile

`Handled` in both profiles: `handle` returns `Ok` once the receiver's receipt
proves admission. A receipt proves admission at the receiver, never
downstream completion or whole-graph drain.

## The link keeper

One worker (`keep`, spawned with `spawn_component_worker`) checks the idle
link every 250 ms and at once when the starting state is complete, so a
receiver that started again gets the producer's contents without waiting for
a change. It skips a check while a delivery holds the link and logs a failed
check at debug level.

## Failures

Each bridge failure is classified by its `ErrorCode` (`delivery_failure` in
`src/component.rs`):

| Code | Class |
|---|---|
| `Busy`, `Closed`, `AcceptanceUnknown`, `StaleGeneration` and other retryable codes | transient |
| `Invalid`, `Incompatible` (the receiver rejects this input) | permanent, under `onPermanentFailure` |
| `StateLost`, a conflicting or expired link state | terminal `LifecycleError`: the activation cannot deliver again and the node fails |

A volatile link whose receiver started again (`StateLost`) forgets the link
and opens a new one; a durable link's state is never forgotten.

**Departure from the standard.** The standard has a reaction make one
delivery attempt per request and leave retries to the graph. This reaction
retries a refused or interrupted attempt itself until the input's
`limits.retryBudgetMs` (default 120 s) runs out, with jittered exponential
backoff from `retryDelayMs` up to 5 s, so a receiver paused for less than
the budget delays the input instead of failing it. The Host dropping
`handle` (an aborting Stop or its deadline) ends a retry wait at once; a
draining Stop waits at most for the rest of the budget. Removing the retry
changes the shared bridge limits in `drasi-bridge-common` and is an open
decision.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: construction validated the configuration and the TLS recipe |
| `start` | Refuses a second Start and a Start before the last cleanup completed; returns `Cancelled` when already cancelled; loads and locks the sender mapping within the Start scope; builds the client, which connects at the first delivery; spawns the link keeper |
| `handle` | Sends the input as one admission and records the receipt in the mapping |
| `pause` | Stops the link checks; the Host calls no `handle` while paused |
| `resume` | Restarts the link checks at once |
| `stop` | Stops the keeper within the link timeout and the Stop deadline, then releases the connection and the mapping lock. On expiry the keeper is kept and the error is retryable; a keeper panic was reported when it happened and does not fail Stop |
| `dispose` | Under `Erase`, removes the durable mapping and its owner record, idempotently; a volatile sender owns nothing |

## Owned state

A durable sender owns its mapping file. It declares `erases_owned_state` and
`owned_state_inventory`: the inventory lists, with a live sender's
`mappingDirectory`, the mappings that record a component which no longer
exists, and erases one the way the erasing Dispose does
(`MappingFile::erase_unowned`).

## Management

The reaction declares no management. Every setting of the link contract,
`profile`, `limits` and `mappingDirectory` is a `state` change (a mapping
refuses another contract); `transport`, `tls` and `onPermanentFailure` are
`runtime`.

## Security

The `tls` transport authenticates the receiver with the `tls` recipe's client
identity, trust roots and pinned peer certificate. A Unix socket is
owner-only and its peer must have the socket owner's UID; a named pipe
refuses remote clients. See
[transports](../../bridge-common/README.md#transports-and-independently-serviceable-control).

## Tests

`src/tests/declaration.rs` covers the lists, claims, refusals and change
classes; `src/tests/lifecycle.rs` the lifecycle without a receiver and the
erasing disposal; `src/tests/owned_state.rs` the inventory. The shared
conformance kit cannot build the sender, because `create` needs the graph
scope (`CreateRequest::scope`), which the kit does not supply. The link with a
receiver is tested in `drasi-bridge-common`'s integration tests.

## Limitations

- The in-reaction retry described under Failures.
