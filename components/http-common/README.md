# Shared HTTP helpers

`drasi-http-common` holds the HTTP code shared by more than one HTTP plugin,
without a component factory or graph executor. Code used by one plugin lives
in that plugin: the webhook routes in `drasi-source-http`, the REST snapshot
reader in `drasi-bootstrap-provider-http` and the routing configuration and batch
envelope in `drasi-reaction-http`. The HTTP source's wire models
(`HttpSourceChange`, `HttpElement`) and the adaptive batching tiers are in
`drasi-network-common`, which this crate depends on.

| Feature | Shared logic |
|---|---|
| `mapping` | JSON/XML/YAML/text payload parsing (`content`) and the one template engine for HTTP source mappings (`template`), used by the HTTP source's webhooks and the HTTP bootstrap provider |
| `client` | reqwest clients on rustls with the ring provider passed explicitly (reqwest is built with `rustls-no-provider`): the bundled Mozilla roots plus configured CAs, an optional client identity, HTTP/1.1 (`client`); and the outbound client of the HTTP reaction and the HTTP bootstrap provider with a `ClientTls`, same-origin redirects up to a limit and an HTTP version (`http1`, `http2`, `auto`) (`http_client`) |

Run `cargo test -p drasi-http-common --all-features` from the workspace root.

Both XML entry points use `quick-xml` 0.41 or newer, including its bounded
namespace handling and linear-time duplicate-attribute checking. Webhook XML
keeps its existing object/attribute/repeated-element shape and preserves text
across entity references and CDATA. Invalid attributes and unclosed elements
fail instead of being partially accepted.
