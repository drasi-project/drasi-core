// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Protocol-independent settings and validation shared by network components.

use anyhow::Result;
#[cfg(feature = "ingress")]
use drasi_contracts::StreamId;
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
use serde_json::Value;
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
use std::collections::BTreeMap;
use std::time::Duration;

pub const MAX_INGRESS_CAPACITY: usize = 1_048_576;
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
/// Upper bound on simultaneously open listener connections.
pub const MAX_CONNECTIONS: usize = 65_536;
/// Upper bound on a per-client request rate or burst.
pub const MAX_RATE_LIMIT: u32 = 1_000_000;
/// Minimum length of a configured bearer token.
pub const MIN_AUTH_TOKEN_BYTES: usize = 16;
/// Upper bound on any configured PEM document.
pub const MAX_PEM_BYTES: usize = 256 * 1024;

pub fn duration(value: u64, field: &str) -> Result<Duration> {
    let value = Duration::from_millis(value);
    drasi_contracts::ConfigurationRefusal::ensure(
        !value.is_zero() && std::time::Instant::now().checked_add(value).is_some(),
        field,
        format!("{field} must be positive and representable"),
    )?;
    Ok(value)
}

pub fn timeout_ms() -> u64 {
    60_000
}

/// Listeners bind the loopback interface unless configured otherwise.
#[cfg(feature = "listener")]
pub fn host() -> String {
    "127.0.0.1".into()
}

#[cfg(feature = "ingress")]
pub fn ingress_capacity() -> usize {
    1024
}

#[cfg(feature = "listener")]
pub fn max_connections() -> usize {
    1024
}

/// Default deadline for a client to send complete request headers.
#[cfg(feature = "listener")]
pub fn header_read_timeout_ms() -> u64 {
    10_000
}

/// Upper bound on `headerReadTimeoutMs`.
#[cfg(feature = "listener")]
pub const MAX_HEADER_READ_TIMEOUT_MS: u64 = 600_000;

/// A configuration string, such as a token or private key, that is never
/// printed by `Debug` (the shared contracts type).
pub use drasi_contracts::SecretString;

/// Whether a connection to `host` stays on this machine: `localhost` or a
/// loopback address (an IPv6 address may be written in brackets).
pub fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Per-client admission rate, in requests (and streamed messages) per second.
#[cfg(feature = "listener")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    pub per_second: u32,
    pub burst: u32,
}

/// Validated PEM material for a TLS listener. A client CA enables mutual TLS:
/// clients must then present a certificate issued by that CA.
#[cfg(feature = "listener")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsMaterial {
    pub certificate_pem: String,
    pub private_key_pem: SecretString,
    pub client_ca_pem: Option<String>,
}

/// Validated access-control settings shared by the HTTP and gRPC listeners.
#[cfg(feature = "listener")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IngressSecurity {
    /// Accepted bearer tokens. Two tokens allow rotation without downtime.
    pub auth_tokens: Vec<SecretString>,
    /// Explicit opt-in to an unauthenticated listener on a non-loopback address.
    pub allow_unauthenticated: bool,
    pub rate_limit: Option<RateLimit>,
    pub tls: Option<TlsMaterial>,
}

/// Raw shared security fields, as they appear in a component configuration.
#[cfg(feature = "listener")]
#[derive(Clone, Copy, Default)]
pub struct SecuritySettings<'a> {
    pub auth_token: Option<&'a SecretString>,
    pub auth_token_secondary: Option<&'a SecretString>,
    pub allow_unauthenticated: bool,
    pub rate_limit_per_second: Option<u32>,
    pub rate_limit_burst: Option<u32>,
    pub tls_certificate_pem: Option<&'a str>,
    pub tls_private_key_pem: Option<&'a SecretString>,
    pub tls_client_ca_pem: Option<&'a str>,
}

#[cfg(feature = "listener")]
impl SecuritySettings<'_> {
    pub fn build(self) -> Result<IngressSecurity> {
        let mut auth_tokens = Vec::new();
        for (field, token) in [
            ("authToken", self.auth_token),
            ("authTokenSecondary", self.auth_token_secondary),
        ] {
            let Some(token) = token else { continue };
            let value = token.expose();
            drasi_contracts::ConfigurationRefusal::ensure(
                value.len() >= MIN_AUTH_TOKEN_BYTES
                    && value.len() <= 4096
                    && value.bytes().all(|byte| byte.is_ascii_graphic()),
                field,
                "auth tokens must be 16..=4096 visible ASCII characters",
            )?;
            auth_tokens.push(token.clone());
        }
        drasi_contracts::ConfigurationRefusal::ensure(
            self.auth_token.is_some() || self.auth_token_secondary.is_none(),
            "authTokenSecondary",
            "authTokenSecondary requires authToken",
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            auth_tokens.len() < 2 || auth_tokens[0] != auth_tokens[1],
            "authToken",
            "authToken and authTokenSecondary must differ",
        )?;
        let rate_limit = match (self.rate_limit_per_second, self.rate_limit_burst) {
            (None, None) => None,
            (None, Some(_)) => {
                return Err(drasi_contracts::ConfigurationRefusal::at(
                    "rateLimitBurst",
                    "rateLimitBurst requires rateLimitPerSecond",
                )
                .into())
            }
            (Some(per_second), burst) => {
                let burst = burst.unwrap_or(per_second);
                drasi_contracts::ConfigurationRefusal::ensure(
                    (1..=MAX_RATE_LIMIT).contains(&per_second)
                        && (1..=MAX_RATE_LIMIT).contains(&burst),
                    "rateLimitPerSecond",
                    "rateLimitPerSecond and rateLimitBurst must be in 1..=1000000",
                )?;
                Some(RateLimit { per_second, burst })
            }
        };
        let tls = match (self.tls_certificate_pem, self.tls_private_key_pem) {
            (None, None) => {
                drasi_contracts::ConfigurationRefusal::ensure(
                    self.tls_client_ca_pem.is_none(),
                    "tlsClientCaPem",
                    "tlsClientCaPem requires tlsCertificatePem and tlsPrivateKeyPem",
                )?;
                None
            }
            (Some(certificate), Some(key)) => {
                let material = TlsMaterial {
                    certificate_pem: certificate.to_owned(),
                    private_key_pem: key.clone(),
                    client_ca_pem: self.tls_client_ca_pem.map(str::to_owned),
                };
                material.validate()?;
                Some(material)
            }
            (Some(_), None) => {
                return Err(drasi_contracts::ConfigurationRefusal::at(
                    "tlsPrivateKeyPem",
                    "tlsCertificatePem and tlsPrivateKeyPem must be configured together",
                )
                .into())
            }
            (None, Some(_)) => {
                return Err(drasi_contracts::ConfigurationRefusal::at(
                    "tlsCertificatePem",
                    "tlsCertificatePem and tlsPrivateKeyPem must be configured together",
                )
                .into())
            }
        };
        Ok(IngressSecurity {
            auth_tokens,
            allow_unauthenticated: self.allow_unauthenticated,
            rate_limit,
            tls,
        })
    }
}

/// Listener and access-control settings shared by every network listener:
/// the HTTP, gRPC and OTel sources and the SSE reaction. Each component
/// flattens it into its own configuration (`#[serde(flatten)]`), so the keys
/// stay at the top level; the component's `deny_unknown_fields` still
/// refuses any key neither declares. The port is the component's own, because
/// defaults (and OTel's two ports) differ.
///
/// Secret fields (`authToken`, `authTokenSecondary`, `tlsPrivateKeyPem`) are
/// host secret references and never printed by `Debug`.
#[cfg(feature = "listener")]
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenerSettings {
    /// Literal IP address to listen on.
    #[serde(default = "host")]
    pub host: String,
    /// Maximum simultaneously open connections.
    #[serde(default = "max_connections")]
    pub max_connections: usize,
    /// Deadline for a client to finish a TLS handshake and send its request
    /// headers (or HTTP/2 preface).
    #[serde(default = "header_read_timeout_ms")]
    pub header_read_timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<SecretString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token_secondary: Option<SecretString>,
    #[serde(default)]
    pub allow_unauthenticated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_per_second: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_burst: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_certificate_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_private_key_pem: Option<SecretString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_ca_pem: Option<String>,
}

#[cfg(feature = "listener")]
impl Default for ListenerSettings {
    fn default() -> Self {
        Self {
            host: host(),
            max_connections: max_connections(),
            header_read_timeout_ms: header_read_timeout_ms(),
            auth_token: None,
            auth_token_secondary: None,
            allow_unauthenticated: false,
            rate_limit_per_second: None,
            rate_limit_burst: None,
            tls_certificate_pem: None,
            tls_private_key_pem: None,
            tls_client_ca_pem: None,
        }
    }
}

/// The descriptions that differ between listeners, for
/// [`ListenerSettings::options`].
#[cfg(feature = "listener")]
pub struct ListenerDescriptions<'a> {
    /// `authToken`: which routes the token protects and how it is sent.
    pub auth_token: &'a str,
    /// `rateLimitPerSecond`: what the per-client rate limit counts.
    pub rate_limit: &'a str,
    /// `headerReadTimeoutMs`: what the header deadline bounds.
    pub header_read_timeout: &'a str,
}

#[cfg(feature = "listener")]
impl ListenerSettings {
    /// Checks every field and returns the validated access-control settings.
    pub fn validate(&self) -> Result<IngressSecurity> {
        self.ip()?;
        drasi_contracts::ConfigurationRefusal::ensure(
            (1..=MAX_CONNECTIONS).contains(&self.max_connections),
            "maxConnections",
            "maxConnections must be in 1..=65536",
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            (1..=MAX_HEADER_READ_TIMEOUT_MS).contains(&self.header_read_timeout_ms),
            "headerReadTimeoutMs",
            "headerReadTimeoutMs must be in 1..=600000",
        )?;
        self.security()
    }

    pub fn ip(&self) -> Result<std::net::IpAddr> {
        self.host.parse().map_err(|_| {
            drasi_contracts::ConfigurationRefusal::at("host", "host must be a literal IP address")
                .into()
        })
    }

    pub fn header_read_timeout(&self) -> Duration {
        Duration::from_millis(self.header_read_timeout_ms)
    }

    /// The validated tokens, rate limit and TLS material.
    pub fn security(&self) -> Result<IngressSecurity> {
        SecuritySettings {
            auth_token: self.auth_token.as_ref(),
            auth_token_secondary: self.auth_token_secondary.as_ref(),
            allow_unauthenticated: self.allow_unauthenticated,
            rate_limit_per_second: self.rate_limit_per_second,
            rate_limit_burst: self.rate_limit_burst,
            tls_certificate_pem: self.tls_certificate_pem.as_deref(),
            tls_private_key_pem: self.tls_private_key_pem.as_ref(),
            tls_client_ca_pem: self.tls_client_ca_pem.as_deref(),
        }
        .build()
    }

    /// Refuses an unauthenticated listener on a non-loopback address unless
    /// `allowUnauthenticated` is explicit. `token_protected` states whether
    /// the routes that admit data (or serve it) rely on the shared bearer
    /// token.
    pub fn validate_exposure(&self, token_protected: bool) -> Result<()> {
        if self.ip()?.is_loopback() || self.allow_unauthenticated {
            return Ok(());
        }
        drasi_contracts::ConfigurationRefusal::ensure(
            !token_protected || self.auth_token.is_some(),
            "host",
            format!(
                "listening on non-loopback address {} requires authToken, or allowUnauthenticated: true behind an authenticating proxy",
                self.host
            ),
        )?;
        Ok(())
    }

    /// Classifies changed listener fields: the address, connection limit,
    /// header deadline and TLS material are bound when the listener starts
    /// (Stop); tokens, the unauthenticated opt-in and rate limits are read
    /// per request (Pause).
    pub fn plan(
        &self,
        proposed: &Self,
        planner: &mut drasi_plugin_sdk::update_planning::BoundaryPlanner,
    ) {
        use drasi_plugin_sdk::lifecycle::UpdateBoundary::{Pause, Stop};
        let (c, p) = (self, proposed);
        planner.field("host", c.host != p.host, Stop);
        planner.field(
            "maxConnections",
            c.max_connections != p.max_connections,
            Stop,
        );
        planner.field(
            "headerReadTimeoutMs",
            c.header_read_timeout_ms != p.header_read_timeout_ms,
            Stop,
        );
        planner.field(
            "tls",
            c.tls_certificate_pem != p.tls_certificate_pem
                || c.tls_private_key_pem != p.tls_private_key_pem
                || c.tls_client_ca_pem != p.tls_client_ca_pem,
            Stop,
        );
        planner.field(
            "authToken",
            c.auth_token != p.auth_token || c.auth_token_secondary != p.auth_token_secondary,
            Pause,
        );
        planner.field(
            "allowUnauthenticated",
            c.allow_unauthenticated != p.allow_unauthenticated,
            Pause,
        );
        planner.field(
            "rateLimit",
            c.rate_limit_per_second != p.rate_limit_per_second
                || c.rate_limit_burst != p.rate_limit_burst,
            Pause,
        );
    }

    /// Published field descriptions and defaults of these settings.
    pub fn options(descriptions: ListenerDescriptions<'_>) -> Vec<drasi_plugin_sdk::config::Field> {
        use drasi_plugin_sdk::{config::Field, config::ValueType::*};
        vec![
            Field::new("host", String, false, "Literal IP address to listen on. A non-loopback address requires authToken, or allowUnauthenticated: true.").default(host()),
            Field::new("maxConnections", Integer, false, "Maximum simultaneously open client connections; further connections are closed immediately.").default(max_connections()).minimum(1).maximum(MAX_CONNECTIONS as u64),
            Field::new("headerReadTimeoutMs", Integer, false, descriptions.header_read_timeout).default(header_read_timeout_ms()).minimum(1).maximum(MAX_HEADER_READ_TIMEOUT_MS),
            Field::new("authToken", String, false, descriptions.auth_token).secret(),
            Field::new("authTokenSecondary", String, false, "Second accepted bearer token, for rotation without downtime. Requires authToken.").secret(),
            Field::new("allowUnauthenticated", Boolean, false, "Permit a non-loopback listener without authToken, for deployments behind an authenticating proxy.").default(false),
            Field::new("rateLimitPerSecond", Integer, false, descriptions.rate_limit).minimum(1).maximum(MAX_RATE_LIMIT as u64),
            Field::new("rateLimitBurst", Integer, false, "Per-client-address burst allowance. Defaults to rateLimitPerSecond.").minimum(1).maximum(MAX_RATE_LIMIT as u64),
            Field::new("tlsCertificatePem", String, false, "PEM certificate chain served by the TLS listener. Requires tlsPrivateKeyPem."),
            Field::new("tlsPrivateKeyPem", String, false, "PEM private key for tlsCertificatePem.").secret(),
            Field::new("tlsClientCaPem", String, false, "PEM CA bundle; when set, clients must present a certificate issued by it (mutual TLS)."),
        ]
    }
}

/// Validated connection and admission settings, without protocol-specific options.
#[cfg(feature = "ingress")]
#[derive(Clone, Debug)]
pub struct IngressConfig {
    pub stream: StreamId,
    pub host: String,
    pub port: u16,
    pub timeout_ms: u64,
    pub ingress_capacity: usize,
    pub max_message_bytes: usize,
    pub max_connections: usize,
    pub security: IngressSecurity,
}

#[cfg(feature = "ingress")]
impl IngressConfig {
    pub fn validate(&self) -> Result<()> {
        self.ip()?;
        duration(self.timeout_ms, "timeoutMs")?;
        drasi_contracts::ConfigurationRefusal::ensure(
            (1..=MAX_INGRESS_CAPACITY).contains(&self.ingress_capacity),
            "ingressCapacity",
            "ingressCapacity must be in 1..=1048576",
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            (1..=MAX_MESSAGE_BYTES).contains(&self.max_message_bytes),
            "maxMessageBytes",
            "maxMessageBytes must be in 1..=33554432",
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            (1..=MAX_CONNECTIONS).contains(&self.max_connections),
            "maxConnections",
            "maxConnections must be in 1..=65536",
        )?;
        if let Some(tls) = &self.security.tls {
            tls.validate()?;
        }
        Ok(())
    }

    pub fn ip(&self) -> Result<std::net::IpAddr> {
        self.host.parse().map_err(|_| {
            drasi_contracts::ConfigurationRefusal::at("host", "host must be a literal IP address")
                .into()
        })
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

/// Field descriptions shared by the source listeners: the admission fields
/// and [`ListenerSettings::options`]. The caller supplies its protocol's
/// default port and message-size limit and what its header deadline bounds.
///
/// Each field carries its change class ([`ingress_change`]): the port,
/// admission limits, address, connection limit, header deadline and TLS
/// material are bound when the listener starts (`runtime`); tokens, the
/// unauthenticated opt-in and rate limits are read per request (`live`). A
/// network ingress source keeps no state that any of them invalidates.
#[cfg(feature = "ingress")]
pub fn ingress_options(
    default_port: u16,
    default_message_bytes: usize,
    message_bytes_description: &str,
    header_read_timeout_description: &str,
) -> Vec<drasi_plugin_sdk::config::Field> {
    use drasi_plugin_sdk::{config::Field, config::ValueType::*};
    let mut fields = vec![
        Field::new("stream", String, true, "Nonempty output stream identifier.")
            .default_description("Required; no default.")
            .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream),
        Field::new(
            "port",
            Integer,
            false,
            "TCP port; zero requests an available local port.",
        )
        .default(default_port)
        .minimum(0)
        .maximum(u16::MAX as u64),
        Field::new(
            "timeoutMs",
            Integer,
            false,
            "Request-body and admission deadline in milliseconds.",
        )
        .default(timeout_ms())
        .minimum(1),
        Field::new(
            "ingressCapacity",
            Integer,
            false,
            "Maximum simultaneous requests being admitted; also bounds the volatile ingress queue.",
        )
        .default(ingress_capacity())
        .minimum(1)
        .maximum(MAX_INGRESS_CAPACITY as u64),
        Field::new("maxMessageBytes", Integer, false, message_bytes_description)
            .default(default_message_bytes)
            .minimum(1)
            .maximum(MAX_MESSAGE_BYTES as u64),
    ];
    fields.extend(ListenerSettings::options(ListenerDescriptions {
        auth_token: "Bearer token required on data and admission routes (Authorization: Bearer <token>). At least 16 visible ASCII characters.",
        rate_limit: "Per-client-address request rate limit; streamed messages count individually. Unset disables rate limiting.",
        header_read_timeout: header_read_timeout_description,
    }));
    fields
        .into_iter()
        .map(|field| match ingress_change(field.name()) {
            Some(class) => field.change(class),
            None => field,
        })
        .collect()
}

/// The change class of a shared ingress setting ([`ingress_options`]), as
/// [`ListenerSettings::plan`] and [`crate::update::ingress_fields`] classify
/// it; `None` for the derived `stream`.
#[cfg(feature = "ingress")]
pub fn ingress_change(name: &str) -> Option<drasi_contracts::ChangeClass> {
    use drasi_contracts::ChangeClass::{Live, Runtime};
    match name {
        "stream" => None,
        "authToken"
        | "authTokenSecondary"
        | "allowUnauthenticated"
        | "rateLimitPerSecond"
        | "rateLimitBurst" => Some(Live),
        _ => Some(Runtime),
    }
}

/// Upper bound on one logged field, so logs never carry whole bodies.
#[cfg(feature = "reaction")]
pub const MAX_LOG_FIELD_LEN: usize = 512;

/// A log-safe rendering of untrusted text: control characters escaped and
/// the length capped at [`MAX_LOG_FIELD_LEN`] bytes.
#[cfg(feature = "reaction")]
pub fn sanitize(text: &str) -> String {
    let mut result = String::with_capacity(text.len().min(MAX_LOG_FIELD_LEN));
    for character in text.chars() {
        if character.is_control() {
            result.extend(character.escape_default());
        } else {
            result.push(character);
        }
        if result.len() >= MAX_LOG_FIELD_LEN {
            let mut end = MAX_LOG_FIELD_LEN;
            while !result.is_char_boundary(end) {
                end -= 1;
            }
            result.truncate(end);
            result.push_str("...");
            break;
        }
    }
    result
}

/// Header and gRPC metadata names carrying the real component and output port
/// that produced each request's data.
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
pub const COMPONENT_HEADER: &str = "x-drasi-component";
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
pub const PORT_HEADER: &str = "x-drasi-port";
/// Header and gRPC metadata name carrying a request's stable delivery
/// identity; see [`delivery_id`].
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
pub const DELIVERY_ID_HEADER: &str = "x-drasi-delivery-id";

/// Names a reaction sets itself; configuration and templates may not set them.
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
pub const RESERVED_HEADERS: [&str; 3] = [COMPONENT_HEADER, PORT_HEADER, DELIVERY_ID_HEADER];

/// The stable identity of the changes `first..=last` from one output:
/// `{component}/{port}/{incarnation}/{sequence}.{ordinal}` for one change, or
/// `{component}/{port}/{incarnation}/{sequence}.{ordinal}-{sequence}.{ordinal}`
/// for a contiguous run. The producer's sequence and the change ordinal are
/// replayed unchanged, so a retried or replayed delivery carries the same
/// identity and a receiver can deduplicate it. The incarnation, a decimal
/// `u64` the graph assigns when the producer's numbering begins
/// (microseconds since the Unix epoch, above every earlier one of that
/// output), keeps a producer restarted, or removed and added again with the
/// same ID, whose sequences start again, from repeating an earlier
/// incarnation's identities: `(incarnation, sequence)` orders the changes of
/// one output across runs. Every graph output carries it, in its producer's
/// marker or the graph's stamp. It contains no transport, retry or
/// configuration identity.
///
/// # Errors
///
/// Returns an error for a change that carries no producer marker.
#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
pub fn delivery_id(
    first: &drasi_contracts::ChangeNotification,
    last: &drasi_contracts::ChangeNotification,
) -> Result<String> {
    use anyhow::Context as _;
    let output = first.output();
    let incarnation = first.incarnation().with_context(|| {
        format!(
            "change {}/{}/{} carries no producer marker: every graph output carries one",
            output.component,
            output.port,
            first.sequence()
        )
    })?;
    let prefix = format!("{}/{}/{incarnation}", output.component, output.port);
    let start = (first.sequence(), first.change().ordinal());
    let end = (last.sequence(), last.change().ordinal());
    Ok(if start == end {
        format!("{prefix}/{}.{}", start.0, start.1)
    } else {
        format!("{prefix}/{}.{}-{}.{}", start.0, start.1, end.0, end.1)
    })
}

#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
pub fn validate_output_templates(value: &Value, extensions: &[&str]) -> Result<()> {
    let Some(templates) = value.get("outputTemplates") else {
        return Ok(());
    };
    use drasi_contracts::RefusesSetting;
    output_templates(templates, extensions).at_setting("outputTemplates")
}

#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
fn output_templates(templates: &Value, extensions: &[&str]) -> Result<()> {
    fn fields<'a>(
        value: &'a Value,
        allowed: &[&str],
    ) -> Result<&'a serde_json::Map<String, Value>> {
        let object = value
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("output template must be an object"))?;
        for field in object.keys() {
            anyhow::ensure!(
                allowed.contains(&field.as_str()),
                "unknown output template field {field}"
            );
        }
        Ok(object)
    }
    let templates = fields(templates, &["routes", "defaultTemplate"])?;
    let mut queries = Vec::new();
    if let Some(default) = templates.get("defaultTemplate") {
        queries.push(default);
    }
    if let Some(routes) = templates.get("routes") {
        queries.extend(
            routes
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("output template routes must be an object"))?
                .values(),
        );
    }
    let mut options = vec!["template"];
    options.extend_from_slice(extensions);
    for query in queries {
        for spec in fields(query, &["added", "updated", "deleted"])?.values() {
            if !spec.is_null() {
                fields(spec, &options)?;
            }
        }
    }
    Ok(())
}

#[cfg(any(feature = "http-reaction", feature = "grpc-reaction"))]
/// `headers` with their names normalized, checked as the setting `field`.
pub fn normalized_headers(
    headers: &BTreeMap<String, String>,
    field: &str,
) -> Result<BTreeMap<String, String>> {
    use drasi_contracts::RefusesSetting;
    let mut result = BTreeMap::new();
    for (key, value) in headers {
        let name: reqwest::header::HeaderName = key.parse().at_setting(field)?;
        let _: reqwest::header::HeaderValue = value.parse().at_setting(field)?;
        drasi_contracts::ConfigurationRefusal::ensure(
            !RESERVED_HEADERS.contains(&name.as_str()),
            field,
            format!("{name} is supplied automatically and may not be configured"),
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            result.insert(name.to_string(), value.clone()).is_none(),
            field,
            "duplicate header name ignoring case",
        )?;
    }
    Ok(result)
}

#[cfg(all(test, feature = "ingress"))]
mod tests {
    use super::*;

    fn token(value: &str) -> SecretString {
        SecretString::new(value)
    }

    #[test]
    fn secrets_never_print() {
        assert_eq!(format!("{:?}", token("a-very-secret-token")), "<redacted>");
    }

    #[test]
    fn security_settings_validate_tokens_rate_limits_and_tls_pairs() {
        let primary = token("0123456789abcdef");
        let short = token("short");
        assert!(SecuritySettings {
            auth_token: Some(&short),
            ..Default::default()
        }
        .build()
        .is_err());
        assert!(SecuritySettings {
            auth_token_secondary: Some(&primary),
            ..Default::default()
        }
        .build()
        .is_err());
        assert!(SecuritySettings {
            auth_token: Some(&primary),
            auth_token_secondary: Some(&primary),
            ..Default::default()
        }
        .build()
        .is_err());
        assert!(SecuritySettings {
            rate_limit_burst: Some(10),
            ..Default::default()
        }
        .build()
        .is_err());
        assert_eq!(
            SecuritySettings {
                rate_limit_per_second: Some(5),
                ..Default::default()
            }
            .build()
            .expect("rate limit")
            .rate_limit,
            Some(RateLimit {
                per_second: 5,
                burst: 5
            })
        );
        assert!(SecuritySettings {
            tls_certificate_pem: Some("cert"),
            ..Default::default()
        }
        .build()
        .is_err());
        assert!(SecuritySettings {
            tls_client_ca_pem: Some("ca"),
            ..Default::default()
        }
        .build()
        .is_err());
    }

    fn listener(value: serde_json::Value) -> ListenerSettings {
        serde_json::from_value(value).expect("listener settings")
    }

    #[test]
    fn non_loopback_exposure_requires_a_token_or_explicit_opt_in() {
        use serde_json::json;
        assert!(listener(json!({})).validate_exposure(true).is_ok());
        assert!(listener(json!({"host": "::1"}))
            .validate_exposure(true)
            .is_ok());
        assert!(listener(json!({"host": "0.0.0.0"}))
            .validate_exposure(true)
            .is_err());
        assert!(listener(json!({"host": "0.0.0.0"}))
            .validate_exposure(false)
            .is_ok());
        assert!(
            listener(json!({"host": "0.0.0.0", "authToken": "0123456789abcdef"}))
                .validate_exposure(true)
                .is_ok()
        );
        assert!(
            listener(json!({"host": "0.0.0.0", "allowUnauthenticated": true}))
                .validate_exposure(true)
                .is_ok()
        );
        assert!(listener(json!({"host": "localhost"})).validate().is_err());
    }

    /// The listener keys stay top-level, and the flattening component still
    /// refuses a key that neither declares.
    #[test]
    fn flattened_settings_keep_unknown_keys_refused() {
        #[derive(serde::Deserialize, serde::Serialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Component {
            port: u16,
            #[serde(flatten)]
            listener: ListenerSettings,
        }
        use serde_json::json;
        let parsed: Component = serde_json::from_value(
            json!({"port": 1, "host": "0.0.0.0", "maxConnections": 2, "rateLimitPerSecond": 3}),
        )
        .expect("flattened keys");
        assert_eq!(parsed.listener.host, "0.0.0.0");
        assert_eq!(parsed.listener.max_connections, 2);
        assert_eq!(parsed.listener.rate_limit_per_second, Some(3));
        assert_eq!(parsed.listener.header_read_timeout_ms, 10_000);
        assert_eq!(
            serde_json::to_value(&parsed).expect("serialize"),
            json!({"port": 1, "host": "0.0.0.0", "maxConnections": 2, "headerReadTimeoutMs": 10000,
                   "allowUnauthenticated": false, "rateLimitPerSecond": 3})
        );
        for unknown in [
            json!({"port": 1, "unknown": true}),
            json!({"port": 1, "listener": {}}),
        ] {
            assert!(serde_json::from_value::<Component>(unknown).is_err());
        }
    }
}

#[cfg(all(test, feature = "reaction"))]
mod reaction_tests {
    use super::*;

    #[test]
    fn sanitize_escapes_control_characters_and_caps_length() {
        assert_eq!(sanitize("a\nb"), "a\\nb");
        let long = "x".repeat(MAX_LOG_FIELD_LEN * 2);
        let clean = sanitize(&long);
        assert!(clean.len() <= MAX_LOG_FIELD_LEN + 3 && clean.ends_with("..."));
        assert!(sanitize(&"é".repeat(400)).len() <= MAX_LOG_FIELD_LEN + 3);
    }
}
