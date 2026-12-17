# HTTP reactions

`drasi-reaction-http` provides two ComputationGraph factories
(implementation `1`, configuration version `1`, plugin ABI 0.1). Both consume
standard graph-change envelopes on their `in` port from any producer: a source,
a continuous model or a query ([reaction input contract](../REACTION-INPUT.md)).

- **`drasi.reaction/http`** sends each change, or each batch of changes
  with adaptive batching, as an HTTP request shaped by optional Handlebars
  templates. Completion is `Handled`: the destination answered a configured
  success status (`200`, `201`, `203`, `204` by default; `202` only when
  configured). It makes one attempt per delivery and classifies a failure as
  transient (with any `Retry-After`) or permanent; the graph owns retries.
  Every request carries a stable `x-drasi-delivery-id`.
- **`drasi.reaction/http-delivery`** is an external delivery reaction for the host
  `DeliveryRunner`. It sends each input batch once to a confirming endpoint and
  completes only on an exact `200` echoing the batch identity.

```sh
cargo build -p drasi-reaction-http --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: architecture, delivery profiles with exact
  duplicate and loss windows, idempotency key, classification,
  templates, lifecycle, management and security model.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults, ranges,
  secrecy and update boundaries, examples, request formats, template
  reference, destination prerequisites and operations.

Minimal configuration: `{"url": "https://hooks.example/drasi"}`.

The `delivery` module publishes the confirmation protocol's request
(`DeliveryRequest`, `DELIVERY_PATH`, `DELIVERY_VERSION`). Its reference
receiver, `HttpDeliveryEndpoint`, owns a DrasiLib `DeliveryRunner`, so it
lives in its own crate,
[`drasi-http-delivery-receiver`](../../http-delivery-receiver/README.md),
which an application hosts itself. The plugin does not depend on DrasiLib.
