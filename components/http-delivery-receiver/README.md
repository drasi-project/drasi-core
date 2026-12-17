# drasi-http-delivery-receiver

The reference receiver of the HTTP delivery reaction's confirmation protocol.
`drasi.reaction/http-delivery` (in
[`drasi-reaction-http`](../reactions/http/README.md)) posts each input batch
to a confirming endpoint and completes the batch's operations only when the
endpoint answers `200` with exactly that batch's identity.
`HttpDeliveryEndpoint` is such an endpoint, which an application hosts
itself.

It is not a plugin. It owns a DrasiLib `DeliveryRunner`, which records which
operations of each batch completed, so it depends on `drasi-lib`; keeping it
out of the reaction crate keeps the plugin free of DrasiLib.

## Use

```rust,ignore
let endpoint = HttpDeliveryEndpoint::new(runner, codec, Box::new(handler), max_message_bytes)?;
let router = endpoint.router(); // serves DELIVERY_PATH (/drasi/delivery/v1)
// Serve `router`; at shutdown:
endpoint.shutdown().await?;     // then join the HTTP server
```

- `runner` is an external-mode `DeliveryRunner` (`DeliveryRunner::new`) whose
  `DeliveryScope` is the sending delivery reaction's: the endpoint derives
  each batch's identity again from the envelope and that scope, and refuses
  a request whose identity disagrees (`409`). A runner that keeps
  transactional state (`DeliveryRunner::new_transactional`) is refused.
- `handler` is the `DeliveryHandler` that applies each operation's effect.
- `max_message_bytes` bounds a request body (`413` above it), at most 16 MiB.

## Behaviour

- One request is processed at a time: a second concurrent request gets `429`.
  An admitted request has 60 seconds (`REQUEST_TIMEOUT`, `504`).
- The runner resumes a batch at its first unfinished operation and answers a
  resent, already completed batch from its recorded progress without running
  the handler again, also after the application restarts the endpoint over the
  same storage.
- Stable identities alone do not make a nontransactional handler's effects
  once-only: an effect the handler applied before it failed is applied again
  when the batch is resent.
- Failures answer with a generic message: `400` for a malformed request or an
  unsupported version, `409` for a conflict with recorded progress or scope,
  `422` for a permanent handler failure, `503` while stopping or otherwise.
  The cause is logged (sanitized) through the `log` facade.
- `shutdown` refuses new requests (`503`), cancels the active one, shuts the
  runner down and drops the handler. The endpoint spawns no worker; the caller
  joins its HTTP server.

The protocol itself is described in
[NETWORK.md](../network-common/NETWORK.md#opt-in-http-completion-service).

```sh
cargo test -p drasi-http-delivery-receiver
```
