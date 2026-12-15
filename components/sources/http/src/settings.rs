// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: 5f929813a20871fd

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`NetworkHttpSource`]: `drasi.network/http-source`, a source

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a source of kind `drasi.network/http-source`, version 1, for
/// DrasiLib's `with_source`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSource {
    /// Bounded prefetch in volatile mode using throughput tiers; each event remains
    /// a separate graph envelope. Not allowed with durable admission. An object
    /// with minBatchSize (default 10), maxBatchSize (default 1000, at most
    /// ingressCapacity), minWaitMs (default 1), maxWaitMs (default 100, at most
    /// 60000) and windowMs (default 5000, at most 3600000); unknown keys are
    /// rejected. Absent disables adaptive batching.
    pub adaptive: Option<drasi_plugin_sdk::settings::Value>,
    /// Permit a non-loopback listener without authToken, for deployments behind an
    /// authenticating proxy.
    ///
    /// Default: `false`.
    pub allow_unauthenticated: bool,
    /// Bearer token required on data and admission routes (Authorization: Bearer
    /// \<token\>). At least 16 visible ASCII characters.
    ///
    /// A secret: write a reference, such as `${secret:name}`.
    pub auth_token: Option<String>,
    /// Second accepted bearer token, for rotation without downtime. Requires
    /// authToken.
    ///
    /// A secret: write a reference, such as `${secret:name}`.
    pub auth_token_secondary: Option<String>,
    /// Deadline in milliseconds for a client to send complete request headers;
    /// bounds slow clients and graceful shutdown.
    ///
    /// Default: `10000`.
    pub header_read_timeout_ms: u32,
    /// Literal IP address to listen on. A non-loopback address requires authToken,
    /// or allowUnauthenticated: true.
    ///
    /// Default: `"127.0.0.1"`.
    pub host: String,
    /// Maximum simultaneous requests being admitted; also bounds the volatile
    /// ingress queue.
    ///
    /// Default: `1024`.
    pub ingress_capacity: u32,
    /// Maximum events in one batch request.
    ///
    /// Default: `1024`.
    pub max_batch_size: u32,
    /// Maximum simultaneously open client connections; further connections are
    /// closed immediately.
    ///
    /// Default: `1024`.
    pub max_connections: u32,
    /// Maximum HTTP request-body size in bytes.
    ///
    /// Default: `2097152`.
    pub max_message_bytes: u32,
    /// TCP port; zero requests an available local port.
    ///
    /// Default: `9000`.
    pub port: u16,
    /// Per-client-address burst allowance. Defaults to rateLimitPerSecond.
    pub rate_limit_burst: Option<u32>,
    /// Per-client-address request rate limit; streamed messages count individually.
    /// Unset disables rate limiting.
    pub rate_limit_per_second: Option<u32>,
    /// Request-body and admission deadline in milliseconds.
    ///
    /// Default: `60000`.
    pub timeout_ms: u64,
    /// PEM certificate chain served by the TLS listener. Requires tlsPrivateKeyPem.
    pub tls_certificate_pem: Option<String>,
    /// PEM CA bundle; when set, clients must present a certificate issued by it
    /// (mutual TLS).
    pub tls_client_ca_pem: Option<String>,
    /// PEM private key for tlsCertificatePem.
    ///
    /// A secret: write a reference, such as `${secret:name}`.
    pub tls_private_key_pem: Option<String>,
    /// Custom webhook routes with authentication, JSON/XML/YAML/text parsing,
    /// conditions, mapping, timestamps and CORS. When present, replaces the
    /// standard event routes. See CONFIGURATION.md.
    pub webhooks: Option<NetworkHttpSourceWebhooks>,
}

impl NetworkHttpSource {
    /// The kind these settings are of.
    pub const KIND: &str = "drasi.network/http-source";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the entry of these settings, to set what has no field here:
    /// `setting(key, value)` for a reference, `storage` or `auto_start`.
    pub fn entry(self) -> Entry {
        Entry::kind(Self::KIND).version(Self::VERSION).config(self)
    }
}

impl Default for NetworkHttpSource {
    fn default() -> Self {
        Self {
            adaptive: None,
            allow_unauthenticated: false,
            auth_token: None,
            auth_token_secondary: None,
            header_read_timeout_ms: 10000,
            host: String::from("127.0.0.1"),
            ingress_capacity: 1024,
            max_batch_size: 1024,
            max_connections: 1024,
            max_message_bytes: 2097152,
            port: 9000,
            rate_limit_burst: None,
            rate_limit_per_second: None,
            timeout_ms: 60000,
            tls_certificate_pem: None,
            tls_client_ca_pem: None,
            tls_private_key_pem: None,
            webhooks: None,
        }
    }
}

impl Serialize for NetworkHttpSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("adaptive", &self.adaptive)?;
        settings.unless("allowUnauthenticated", &self.allow_unauthenticated, &false)?;
        settings.optional("authToken", &self.auth_token)?;
        settings.optional("authTokenSecondary", &self.auth_token_secondary)?;
        settings.unless("headerReadTimeoutMs", &self.header_read_timeout_ms, &10000)?;
        settings.unless("host", self.host.as_str(), "127.0.0.1")?;
        settings.unless("ingressCapacity", &self.ingress_capacity, &1024)?;
        settings.unless("maxBatchSize", &self.max_batch_size, &1024)?;
        settings.unless("maxConnections", &self.max_connections, &1024)?;
        settings.unless("maxMessageBytes", &self.max_message_bytes, &2097152)?;
        settings.unless("port", &self.port, &9000)?;
        settings.optional("rateLimitBurst", &self.rate_limit_burst)?;
        settings.optional("rateLimitPerSecond", &self.rate_limit_per_second)?;
        settings.unless("timeoutMs", &self.timeout_ms, &60000)?;
        settings.optional("tlsCertificatePem", &self.tls_certificate_pem)?;
        settings.optional("tlsClientCaPem", &self.tls_client_ca_pem)?;
        settings.optional("tlsPrivateKeyPem", &self.tls_private_key_pem)?;
        settings.optional("webhooks", &self.webhooks)?;
        settings.end()
    }
}

impl From<NetworkHttpSource> for Entry {
    fn from(settings: NetworkHttpSource) -> Self {
        settings.entry()
    }
}

/// The `webhooks` setting of [`NetworkHttpSource`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceWebhooks {
    /// CORS settings (see CONFIGURATION.md).
    pub cors: Option<NetworkHttpSourceCors>,
    /// What a mapping or routing problem does: acceptAndLog, acceptAndSkip or
    /// reject.
    ///
    /// Default: `"acceptAndLog"`.
    pub error_behavior: NetworkHttpSourceErrorBehavior,
    /// Webhook routes.
    pub routes: Vec<NetworkHttpSourceRoutesItem>,
}

impl NetworkHttpSourceWebhooks {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(routes: Vec<NetworkHttpSourceRoutesItem>) -> Self {
        Self {
            cors: None,
            error_behavior: NetworkHttpSourceErrorBehavior::AcceptAndLog,
            routes,
        }
    }
}

impl Serialize for NetworkHttpSourceWebhooks {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("cors", &self.cors)?;
        settings.unless(
            "errorBehavior",
            &self.error_behavior,
            &NetworkHttpSourceErrorBehavior::AcceptAndLog,
        )?;
        settings.required("routes", &self.routes)?;
        settings.end()
    }
}

/// The `cors` setting of [`NetworkHttpSourceWebhooks`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceCors {
    /// Whether credentials are allowed.
    ///
    /// Default: `false`.
    pub allow_credentials: bool,
    /// Allowed request headers.
    ///
    /// Default: `["Content-Type","Authorization","X-Requested-With"]`.
    pub allow_headers: Option<Vec<String>>,
    /// Allowed methods.
    ///
    /// Default: `["GET","POST","PUT","PATCH","DELETE","OPTIONS"]`.
    pub allow_methods: Option<Vec<String>>,
    /// Allowed origins; none by default, so a browser on another origin is refused
    /// until it is listed. \["*"\] allows every origin.
    ///
    /// Default: `[]`.
    pub allow_origins: Vec<String>,
    /// Whether CORS headers are served.
    ///
    /// Default: `true`.
    pub enabled: bool,
    /// Response headers exposed to the browser.
    pub expose_headers: Option<Vec<String>>,
    /// Preflight cache duration in milliseconds; the Access-Control-Max-Age header
    /// carries whole seconds.
    ///
    /// Default: `3600000`.
    pub max_age_ms: u64,
}

impl Default for NetworkHttpSourceCors {
    fn default() -> Self {
        Self {
            allow_credentials: false,
            allow_headers: None,
            allow_methods: None,
            allow_origins: Vec::new(),
            enabled: true,
            expose_headers: None,
            max_age_ms: 3600000,
        }
    }
}

impl Serialize for NetworkHttpSourceCors {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless("allowCredentials", &self.allow_credentials, &false)?;
        settings.optional("allowHeaders", &self.allow_headers)?;
        settings.optional("allowMethods", &self.allow_methods)?;
        if !self.allow_origins.is_empty() {
            settings.required("allowOrigins", &self.allow_origins)?;
        }
        settings.unless("enabled", &self.enabled, &true)?;
        settings.optional("exposeHeaders", &self.expose_headers)?;
        settings.unless("maxAgeMs", &self.max_age_ms, &3600000)?;
        settings.end()
    }
}

/// The values of the `errorBehavior` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceErrorBehavior {
    /// `acceptAndLog`
    AcceptAndLog,
    /// `acceptAndSkip`
    AcceptAndSkip,
    /// `reject`
    Reject,
}

impl NetworkHttpSourceErrorBehavior {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AcceptAndLog => "acceptAndLog",
            Self::AcceptAndSkip => "acceptAndSkip",
            Self::Reject => "reject",
        }
    }
}

impl Serialize for NetworkHttpSourceErrorBehavior {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// An item of the `routes` setting of [`NetworkHttpSourceWebhooks`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceRoutesItem {
    /// Authentication; when both are configured, both must pass.
    pub auth: Option<NetworkHttpSourceAuth>,
    /// Overrides the routes' errorBehavior.
    pub error_behavior: Option<NetworkHttpSourceRoutesItemErrorBehavior>,
    /// Payload-to-graph mappings, tried in order (see CONFIGURATION.md).
    pub mappings: Vec<NetworkHttpSourceMappingsItem>,
    /// HTTP methods accepted (GET, POST, PUT, PATCH, DELETE).
    ///
    /// Default: `["POST"]`.
    pub methods: Option<Vec<drasi_plugin_sdk::settings::Value>>,
    /// The route path; it starts with / and may contain {name} parameters.
    pub path: String,
}

impl NetworkHttpSourceRoutesItem {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(mappings: Vec<NetworkHttpSourceMappingsItem>, path: impl Into<String>) -> Self {
        Self {
            auth: None,
            error_behavior: None,
            mappings,
            methods: None,
            path: path.into(),
        }
    }
}

impl Serialize for NetworkHttpSourceRoutesItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("auth", &self.auth)?;
        settings.optional("errorBehavior", &self.error_behavior)?;
        settings.required("mappings", &self.mappings)?;
        settings.optional("methods", &self.methods)?;
        settings.required("path", &self.path)?;
        settings.end()
    }
}

/// The `auth` setting of [`NetworkHttpSourceRoutesItem`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NetworkHttpSourceAuth {
    /// A bearer token in the Authorization header.
    pub bearer: Option<NetworkHttpSourceBearer>,
    /// An HMAC signature of the request body.
    pub signature: Option<NetworkHttpSourceSignature>,
}

impl Serialize for NetworkHttpSourceAuth {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("bearer", &self.bearer)?;
        settings.optional("signature", &self.signature)?;
        settings.end()
    }
}

/// The `bearer` setting of [`NetworkHttpSourceAuth`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceBearer {
    /// The expected bearer token (the scheme is case-insensitive).
    ///
    /// A secret: write a reference, such as `${secret:name}`.
    pub token: String,
}

impl NetworkHttpSourceBearer {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }
}

impl Serialize for NetworkHttpSourceBearer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.required("token", &self.token)?;
        settings.end()
    }
}

/// The `signature` setting of [`NetworkHttpSourceAuth`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceSignature {
    /// hex or base64.
    ///
    /// Default: `"hex"`.
    pub encoding: NetworkHttpSourceEncoding,
    /// The request header that carries the signature.
    pub header: String,
    /// A prefix before the encoded signature, such as sha256=.
    pub prefix: Option<String>,
    /// The HMAC key.
    ///
    /// A secret: write a reference, such as `${secret:name}`.
    pub secret: String,
    /// hmacSha1 or hmacSha256.
    pub r#type: NetworkHttpSourceType,
}

impl NetworkHttpSourceSignature {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(
        header: impl Into<String>,
        secret: impl Into<String>,
        r#type: NetworkHttpSourceType,
    ) -> Self {
        Self {
            encoding: NetworkHttpSourceEncoding::Hex,
            header: header.into(),
            prefix: None,
            secret: secret.into(),
            r#type,
        }
    }
}

impl Serialize for NetworkHttpSourceSignature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless("encoding", &self.encoding, &NetworkHttpSourceEncoding::Hex)?;
        settings.required("header", &self.header)?;
        settings.optional("prefix", &self.prefix)?;
        settings.required("secret", &self.secret)?;
        settings.required("type", &self.r#type)?;
        settings.end()
    }
}

/// The values of the `encoding` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceEncoding {
    /// `hex`
    Hex,
    /// `base64`
    Base64,
}

impl NetworkHttpSourceEncoding {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::Base64 => "base64",
        }
    }
}

impl Serialize for NetworkHttpSourceEncoding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `type` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceType {
    /// `hmacSha1`
    HmacSha1,
    /// `hmacSha256`
    HmacSha256,
}

impl NetworkHttpSourceType {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HmacSha1 => "hmacSha1",
            Self::HmacSha256 => "hmacSha256",
        }
    }
}

impl Serialize for NetworkHttpSourceType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `errorBehavior` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceRoutesItemErrorBehavior {
    /// `acceptAndLog`
    AcceptAndLog,
    /// `acceptAndSkip`
    AcceptAndSkip,
    /// `reject`
    Reject,
}

impl NetworkHttpSourceRoutesItemErrorBehavior {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AcceptAndLog => "acceptAndLog",
            Self::AcceptAndSkip => "acceptAndSkip",
            Self::Reject => "reject",
        }
    }
}

impl Serialize for NetworkHttpSourceRoutesItemErrorBehavior {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// An item of the `mappings` setting of [`NetworkHttpSourceRoutesItem`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceMappingsItem {
    /// The change time: a template string, or {value, format} with format iso8601,
    /// unixSeconds, unixMillis or unixNanos.
    pub effective_from: Option<drasi_plugin_sdk::settings::Value>,
    /// node or relation.
    pub element_type: NetworkHttpSourceElementType,
    /// The change operation: insert, update or delete.
    pub operation: Option<NetworkHttpSourceOperation>,
    /// A payload path whose value selects the operation through operationMap.
    pub operation_from: Option<String>,
    /// Maps values found at operationFrom to insert, update or delete.
    pub operation_map:
        Option<std::collections::BTreeMap<String, NetworkHttpSourceOperationMapValue>>,
    /// The element to produce.
    pub template: NetworkHttpSourceTemplate,
    /// When this mapping applies.
    pub when: Option<NetworkHttpSourceWhen>,
}

impl NetworkHttpSourceMappingsItem {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(
        element_type: NetworkHttpSourceElementType,
        template: NetworkHttpSourceTemplate,
    ) -> Self {
        Self {
            effective_from: None,
            element_type,
            operation: None,
            operation_from: None,
            operation_map: None,
            template,
            when: None,
        }
    }
}

impl Serialize for NetworkHttpSourceMappingsItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("effectiveFrom", &self.effective_from)?;
        settings.required("elementType", &self.element_type)?;
        settings.optional("operation", &self.operation)?;
        settings.optional("operationFrom", &self.operation_from)?;
        settings.optional("operationMap", &self.operation_map)?;
        settings.required("template", &self.template)?;
        settings.optional("when", &self.when)?;
        settings.end()
    }
}

/// The values of the `elementType` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceElementType {
    /// `node`
    Node,
    /// `relation`
    Relation,
}

impl NetworkHttpSourceElementType {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Relation => "relation",
        }
    }
}

impl Serialize for NetworkHttpSourceElementType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `operation` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceOperation {
    /// `insert`
    Insert,
    /// `update`
    Update,
    /// `delete`
    Delete,
}

impl NetworkHttpSourceOperation {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

impl Serialize for NetworkHttpSourceOperation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `operationMap` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum NetworkHttpSourceOperationMapValue {
    /// `insert`
    Insert,
    /// `update`
    Update,
    /// `delete`
    Delete,
}

impl NetworkHttpSourceOperationMapValue {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

impl Serialize for NetworkHttpSourceOperationMapValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The `template` setting of [`NetworkHttpSourceMappingsItem`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkHttpSourceTemplate {
    /// Template of a relation's start node ID.
    pub from: Option<String>,
    /// Template of the element ID.
    pub id: String,
    /// Templates of the element labels.
    pub labels: Vec<String>,
    /// Property templates: an object of templates, or one template that renders an
    /// object.
    pub properties: Option<drasi_plugin_sdk::settings::Value>,
    /// Template of a relation's end node ID.
    pub to: Option<String>,
}

impl NetworkHttpSourceTemplate {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(id: impl Into<String>, labels: Vec<String>) -> Self {
        Self {
            from: None,
            id: id.into(),
            labels,
            properties: None,
            to: None,
        }
    }
}

impl Serialize for NetworkHttpSourceTemplate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("from", &self.from)?;
        settings.required("id", &self.id)?;
        settings.required("labels", &self.labels)?;
        settings.optional("properties", &self.properties)?;
        settings.optional("to", &self.to)?;
        settings.end()
    }
}

/// The `when` setting of [`NetworkHttpSourceMappingsItem`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NetworkHttpSourceWhen {
    /// The value must contain this.
    pub contains: Option<String>,
    /// The value must equal this.
    pub equals: Option<String>,
    /// A payload path (dot notation) to test.
    pub field: Option<String>,
    /// A request header to test.
    pub header: Option<String>,
    /// The value must match this regular expression.
    pub regex: Option<String>,
}

impl Serialize for NetworkHttpSourceWhen {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("contains", &self.contains)?;
        settings.optional("equals", &self.equals)?;
        settings.optional("field", &self.field)?;
        settings.optional("header", &self.header)?;
        settings.optional("regex", &self.regex)?;
        settings.end()
    }
}
