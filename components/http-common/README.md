# Shared HTTP protocols

`drasi-http-common` owns `HttpSourceChange`, `HttpElement` and the conversion to
Drasi graph changes used by the HTTP source plugin. Optional
modules contain the extracted webhook, REST-bootstrap and reaction logic,
without a component factory or graph executor.

The JSON field names, nanosecond wire timestamps, millisecond graph timestamps,
nested values and relation direction retain their existing meaning. The ordinary
`drasi-source-http` package re-exports the same public types and converter, so
existing Rust imports remain valid.

| Feature | Shared logic |
|---|---|
| `webhook` | Authentication, JSON/XML/YAML/text parsing, route/condition matching, mapping, CORS and the published HTTP configuration DTO boundary |
| `adaptive` | Original ingress throughput tiers and bounded telemetry |
| `bootstrap` | Endpoint configuration, auth/OAuth caching, pagination, response mapping and streamed REST snapshot reading |
| `reaction` | HTTP output configuration, the batch envelope wire DTO and template routing |
| `client` (enabled by `bootstrap` and `reaction`) | reqwest clients on rustls with the ring provider passed explicitly (reqwest is built with `rustls-no-provider`): the bundled Mozilla roots plus configured CAs, an optional client identity, HTTP/1.1 |

Plugin libraries consume the shared protocol logic directly. The helper
regression suites live with their implementation.

Run `cargo test -p drasi-http-common --all-features` from the workspace root.

Both XML entry points use `quick-xml` 0.41 or newer, including its bounded
namespace handling and linear-time duplicate-attribute checking. Webhook XML
keeps its existing object/attribute/repeated-element shape and preserves text
across entity references and CDATA. Invalid attributes and unclosed elements
fail instead of being partially accepted.
