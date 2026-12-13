# HTTP source

`drasi-source-http` provides `drasi.network/http-source`
(implementation `1`, configuration version `1`, plugin ABI 0.2). It accepts
graph changes over HTTP, through standard event routes or configured webhook
routes, and emits them on its `out` port as `GraphChangeCodec` envelopes.

```sh
cargo build -p drasi-source-http --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: architecture, admission modes (volatile,
  server-sequenced durable, session protocol), lifecycle, management, security
  model and failure model.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults, ranges
  and update boundaries, request formats, webhooks, durable admission,
  exposure rules and operations.

Minimal configuration: `{"stream": "orders"}` listens on `127.0.0.1:9000`.
`stream` is derived: a graph definition leaves it out (so its minimal settings
are empty) and DrasiLib fills it with the `out` port's stream; only a host
building the configuration by hand supplies it.
Listening on another address requires `authToken`, webhook route
authentication, or an explicit `allowUnauthenticated: true`.

## Incoming trace context

Standard events, batches, webhooks and durable admission extract W3C
`traceparent` and optional `tracestate` through the shared SDK. An incoming
trace ID and sampling decision are preserved; `source.publish` gets a new
span ID with the supplied sender span as its parent. Missing headers start
normal context-free ingestion. Malformed metadata logs a warning and is
ignored without rejecting the event. Context is transient, never part of
event data or durable receipt identity.
