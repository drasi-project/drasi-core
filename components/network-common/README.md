# Network shared helpers

This crate holds the code shared by the HTTP, gRPC and OpenTelemetry components,
the client TLS settings of every outbound connection and the rustls client
connections of the PostgreSQL and MySQL components. It
contains no component implementation, plugin export or registered factory.

| Module | Feature | Contents |
|---|---|---|
| `config` | always (items gated by feature) | `SecretString` (always; `drasi_contracts::SecretString`); the listener settings shared by every listening component (`ListenerSettings`: address, connection limit, header deadline, tokens, rate limit and TLS, flattened into each configuration; its exposure rule, update boundaries and field declarations), the security settings built from them (`SecuritySettings`, `IngressSecurity`, `TlsMaterial`, `RateLimit`) and secure defaults (`listener`); `IngressConfig` and `ingress_options` (`ingress`); reaction helpers: reserved headers, `delivery_id`, `sanitize` (reaction features) |
| `gate` | `listener` | `RequestGate`, the pause gate of a listener: Pause refuses new gated requests and returns once those inside have ended; used by the source ingress and the SSE reaction |
| `security` | `listener` | Constant-time bearer-token `Authenticator` (case-insensitive scheme; `authorize_token` for a token sent outside the header), with HMAC request signatures for webhook routes (`request-signatures`, enabled by `http-source`), per-client `RateLimiter`, TLS server configuration (rustls, ring) |
| `http_client` | `http-client` (enabled by `http-reaction`) | The outbound HTTP client of the HTTP reaction and the HTTP bootstrap provider: reqwest on rustls (ring) with the bundled Mozilla roots plus a `ClientTls`, same-origin redirects up to a limit and an HTTP version (`http1`, `http2`, `auto`) |
| `server` | `listener` | The shared HTTP listener: TLS, connection cap, header-read timeout, graceful drain; used by the HTTP source and the SSE reaction |
| `grpc_incoming` | `grpc-listener` | The connection-limited, TLS-capable incoming stream for tonic servers (HTTP/2 preface deadline, concurrent handshakes); used by the gRPC and OTel sources |
| `ingress` | `ingress` | `SourceRuntime` (listener ownership, Start with cancellation and deadline, one or several listeners per activation (`start_listeners`), Pause gating of data admission, Drain/Abort Stop, live settings) and `Ingress` (access control, request slots, volatile admission, all-or-nothing volatile group admission (`admit_all`), typed `IngressError`). Drain stops accepting but lets in-flight admissions finish and answer; Abort interrupts them as uncertain |
| `durable` | `ingress` | Durable admission with back-pressure (`admit_wait`): the session protocol, and the server-sequenced producer used by standard routes. Batches are not atomic; the committed prefix is always reported |
| `update` | always | `BoundaryPlanner` for classifying configuration changes, `ensure_same_component`, `inputs_changed` |
| `retry` | `reaction` | Reaction delivery retries: jittered exponential backoff, `Retry-After` (`parse_retry_after`, from `drasi_contracts::reconnect`), a total time budget; `InputOutcome` applies a reaction's `onPermanentFailure` to the changes of one input |
| `wire` | protocol features | HTTP and gRPC change conversion, and reaction output projection |
| `batching` | reaction and `ingress` features | The one adaptive batching configuration (`AdaptiveBatchSettings`, the published `adaptive` object), its validator and the reaction host-batching policy |
| `client_tls` | `client-tls` (enabled by the reaction features) | `ClientTls`, the one client TLS settings type of every outbound connection (database sources and reactions, HTTP and gRPC reactions): the `tlsCaPem`, `tlsClientCertificatePem` and secret `tlsClientPrivateKeyPem` fields, one 256 KiB limit per PEM value, one validation and the field declarations; and rustls client connections for database protocols (PostgreSQL, MySQL): the explicit ring provider, the system trust store plus configured CAs, full (the default), chain-only or no server verification, and PKCS#8, PKCS#1 or SEC1 client keys |

Each component owns its configuration type, defaults and validation, flattens
`ListenerSettings` into it when it listens, and builds an `IngressConfig` from
it when it admits source data. `http-source`, `grpc-source`, `http-reaction` and
`grpc-reaction` select the transport helpers; `listener` provides the shared
server for components that serve clients. The default feature set has no
HTTP or gRPC dependencies.

HTTP message types and conversion come from `drasi-http-common`; gRPC protocol
types come from `drasi-grpc-common`.

Applications should depend on the [individual component crates](../PLUGINS.md).
For the shared admission and delivery contracts, see the
[network protocol guide](NETWORK.md); for what production components
must implement, see the [source standard](../sources/SOURCE-GUIDE.md)
and the [reaction standard](../reactions/REACTION-GUIDE.md).
