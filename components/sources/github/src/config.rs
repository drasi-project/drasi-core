// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration of `drasi.source/github`.

use anyhow::Result;
use drasi_github_common::{rest::parse_api_url, RepositoryName, RepositorySelector};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{
    definition::DerivedSetting, ChangeClass, ConfigurationRefusal, SecretString, StreamId,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

/// The default listener port.
pub const DEFAULT_PORT: u16 = 9100;
/// The default webhook route.
pub const DEFAULT_WEBHOOK_PATH: &str = "/webhook";
/// The default largest payload accepted: GitHub's own limit.
pub const DEFAULT_MAX_PAYLOAD_BYTES: u64 = 25 * 1024 * 1024;
/// The default request deadline. GitHub gives up after ten seconds.
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 10_000;
/// The default header-read deadline.
pub const DEFAULT_HEADER_READ_TIMEOUT_MS: u64 = 10_000;
/// The default connection limit.
pub const DEFAULT_MAX_CONNECTIONS: u64 = 256;
/// The default interval between delivery log checks: five minutes.
pub const DEFAULT_DELIVERY_CHECK_INTERVAL_MS: u64 = 300_000;
/// How long event nodes are kept by default: one day.
pub const DEFAULT_EVENT_RETENTION_MS: u64 = 86_400_000;
/// How long closed objects are kept by default: seven days.
pub const DEFAULT_CLOSED_RETENTION_MS: u64 = 604_800_000;
/// How long handled delivery IDs are remembered by default: seven days.
pub const DEFAULT_DELIVERY_RETENTION_MS: u64 = 604_800_000;
/// The default interval between retention checks: one minute.
pub const DEFAULT_RETENTION_CHECK_INTERVAL_MS: u64 = 60_000;
/// The default number of concurrent reads.
pub const DEFAULT_READ_CONCURRENCY: u64 = 4;
/// The default page limit of one list.
pub const DEFAULT_MAX_PAGES: u64 = 100;
/// The default deadline of one GitHub request.
pub const DEFAULT_API_TIMEOUT_MS: u64 = 30_000;
/// The default largest journal: 256 MiB.
pub const DEFAULT_MAX_JOURNAL_BYTES: u64 = 256 * 1024 * 1024;
/// The default deadline a snapshot gives its read of GitHub.
pub const DEFAULT_SNAPSHOT_READ_TIMEOUT_MS: u64 = 300_000;

/// One webhook's delivery log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryLog {
    /// The GitHub App's webhook (read with the App's JWT).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app: bool,
    /// A repository webhook's repository, `owner/name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryName>,
    /// An organization webhook's organization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The repository or organization webhook's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_id: Option<u64>,
}

impl DeliveryLog {
    /// The key its cursor is kept under.
    pub fn key(&self) -> String {
        match (&self.repository, &self.organization, self.hook_id) {
            (Some(repository), _, Some(hook)) => format!("repo:{}:{hook}", repository.key()),
            (_, Some(organization), Some(hook)) => {
                format!("org:{}:{hook}", organization.to_ascii_lowercase())
            }
            _ => "app".into(),
        }
    }

    /// The log's path in the REST API.
    pub fn path(&self) -> String {
        match (&self.repository, &self.organization, self.hook_id) {
            (Some(repository), _, Some(hook)) => format!(
                "repos/{}/{}/hooks/{hook}/deliveries",
                repository.owner(),
                repository.name()
            ),
            (_, Some(organization), Some(hook)) => {
                format!("orgs/{organization}/hooks/{hook}/deliveries")
            }
            _ => "app/hook/deliveries".into(),
        }
    }

    fn validate(&self, index: usize) -> Result<()> {
        let one = usize::from(self.app)
            + usize::from(self.repository.is_some())
            + usize::from(self.organization.is_some());
        ConfigurationRefusal::ensure(
            one == 1,
            format!("deliveryLogs[{index}]"),
            "a delivery log is one of {app: true}, {repository, hookId} or {organization, hookId}",
        )?;
        ConfigurationRefusal::ensure(
            self.app == self.hook_id.is_none(),
            format!("deliveryLogs[{index}].hookId"),
            "a repository or organization webhook's log needs its hookId; the App's has none",
        )?;
        if let Some(organization) = &self.organization {
            ConfigurationRefusal::ensure(
                RepositorySelector::parse(&format!("{organization}/*")).is_ok(),
                format!("deliveryLogs[{index}].organization"),
                "not a GitHub organization",
            )?;
        }
        Ok(())
    }
}

/// Settings of one GitHub source. Secrets (`webhookSecret`,
/// `webhookSecretSecondary`, `token`, `tlsPrivateKeyPem`) are never printed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitHubSourceConfig {
    /// The output stream (set from the graph).
    pub stream: StreamId,
    /// The journal file.
    pub path: PathBuf,
    /// The repositories served: `owner/name` or `owner/*`.
    pub repositories: Vec<RepositorySelector>,
    /// The REST API's base URL.
    #[serde(default = "default_api_url")]
    pub api_url: String,
    /// The webhook secret.
    pub webhook_secret: SecretString,
    /// A second accepted webhook secret, for rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_secret_secondary: Option<SecretString>,
    /// A fixed token (a fine-grained personal access token), instead of the
    /// bound identity provider's tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<SecretString>,
    /// The listener's address.
    #[serde(default = "default_host")]
    pub host: String,
    /// The listener's port; 0 picks a free one.
    #[serde(default = "default_port")]
    pub port: u16,
    /// The webhook route.
    #[serde(default = "default_webhook_path")]
    pub webhook_path: String,
    /// The largest payload accepted.
    #[serde(default = "default_max_payload_bytes")]
    pub max_payload_bytes: u64,
    /// The deadline of one webhook request.
    #[serde(default = "default_request_timeout_ms")]
    pub request_timeout_ms: u64,
    /// The deadline for a client's request headers.
    #[serde(default = "default_header_read_timeout_ms")]
    pub header_read_timeout_ms: u64,
    /// Simultaneously open connections.
    #[serde(default = "default_max_connections")]
    pub max_connections: u64,
    /// TLS certificate chain, PEM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_certificate_pem: Option<String>,
    /// TLS private key, PEM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_private_key_pem: Option<SecretString>,
    /// The delivery logs to recover failed deliveries from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivery_logs: Vec<DeliveryLog>,
    /// How often the delivery logs are read.
    #[serde(default = "default_delivery_check_interval_ms")]
    pub delivery_check_interval_ms: u64,
    /// How long event nodes are kept.
    #[serde(default = "default_event_retention_ms")]
    pub event_retention_ms: u64,
    /// How long closed objects are kept.
    #[serde(default = "default_closed_retention_ms")]
    pub closed_retention_ms: u64,
    /// How long handled delivery IDs are remembered.
    #[serde(default = "default_delivery_retention_ms")]
    pub delivery_retention_ms: u64,
    /// How often retention runs.
    #[serde(default = "default_retention_check_interval_ms")]
    pub retention_check_interval_ms: u64,
    /// Read GitHub's current state at every start.
    #[serde(default = "default_true")]
    pub read_on_start: bool,
    /// Read the comments and review comments of open issues and pull
    /// requests when reading every repository.
    #[serde(default = "default_true")]
    pub read_comments: bool,
    /// How many objects are read at once.
    #[serde(default = "default_read_concurrency")]
    pub read_concurrency: u64,
    /// The most pages one list follows.
    #[serde(default = "default_max_pages")]
    pub max_pages: u64,
    /// The deadline of one GitHub request.
    #[serde(default = "default_api_timeout_ms")]
    pub api_timeout_ms: u64,
    /// How long a snapshot waits for its read of GitHub.
    #[serde(default = "default_snapshot_read_timeout_ms")]
    pub snapshot_read_timeout_ms: u64,
    /// The largest journal, in bytes.
    #[serde(default = "default_max_journal_bytes")]
    pub max_journal_bytes: u64,
    /// While every subscriber is stopped, the journal keeps at most this many
    /// bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_history_limit_bytes: Option<u64>,
}

fn default_api_url() -> String {
    drasi_github_common::rest::DEFAULT_API_URL.into()
}
fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_webhook_path() -> String {
    DEFAULT_WEBHOOK_PATH.into()
}
fn default_max_payload_bytes() -> u64 {
    DEFAULT_MAX_PAYLOAD_BYTES
}
fn default_request_timeout_ms() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_MS
}
fn default_header_read_timeout_ms() -> u64 {
    DEFAULT_HEADER_READ_TIMEOUT_MS
}
fn default_max_connections() -> u64 {
    DEFAULT_MAX_CONNECTIONS
}
fn default_delivery_check_interval_ms() -> u64 {
    DEFAULT_DELIVERY_CHECK_INTERVAL_MS
}
fn default_event_retention_ms() -> u64 {
    DEFAULT_EVENT_RETENTION_MS
}
fn default_closed_retention_ms() -> u64 {
    DEFAULT_CLOSED_RETENTION_MS
}
fn default_delivery_retention_ms() -> u64 {
    DEFAULT_DELIVERY_RETENTION_MS
}
fn default_retention_check_interval_ms() -> u64 {
    DEFAULT_RETENTION_CHECK_INTERVAL_MS
}
fn default_true() -> bool {
    true
}
fn default_read_concurrency() -> u64 {
    DEFAULT_READ_CONCURRENCY
}
fn default_max_pages() -> u64 {
    DEFAULT_MAX_PAGES
}
fn default_api_timeout_ms() -> u64 {
    DEFAULT_API_TIMEOUT_MS
}
fn default_snapshot_read_timeout_ms() -> u64 {
    DEFAULT_SNAPSHOT_READ_TIMEOUT_MS
}
fn default_max_journal_bytes() -> u64 {
    DEFAULT_MAX_JOURNAL_BYTES
}

impl GitHubSourceConfig {
    /// Parses and checks a configuration.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key or wrong type, or a
    /// [`ConfigurationRefusal`] naming the first invalid setting.
    pub fn from_value(value: &Value) -> Result<Self> {
        let schema = definition();
        schema.published().validate(value)?;
        schema.details().validate(value)?;
        if let Some(repositories) = value["repositories"].as_array() {
            for (index, selector) in repositories.iter().enumerate() {
                if let Some(selector) = selector.as_str() {
                    RepositorySelector::parse(selector).map_err(|error| {
                        ConfigurationRefusal::at(
                            format!("repositories[{index}]"),
                            error.to_string(),
                        )
                    })?;
                }
            }
        }
        if let Some(logs) = value["deliveryLogs"].as_array() {
            for (index, log) in logs.iter().enumerate() {
                if let Some(repository) = log["repository"].as_str() {
                    RepositoryName::parse(repository).map_err(|error| {
                        ConfigurationRefusal::at(
                            format!("deliveryLogs[{index}].repository"),
                            error.to_string(),
                        )
                    })?;
                }
            }
        }
        let config: Self = serde_json::from_value(value.clone())?;
        config.validate()?;
        Ok(config)
    }

    /// Checks what the published schema cannot express.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigurationRefusal`] naming the first invalid setting.
    pub fn validate(&self) -> Result<()> {
        ConfigurationRefusal::ensure(
            !self.repositories.is_empty(),
            "repositories",
            "name at least one repository, as owner/name or owner/*",
        )?;
        ConfigurationRefusal::ensure(
            !self.path.as_os_str().is_empty(),
            "path",
            "path names the journal file",
        )?;
        parse_api_url(&self.api_url)
            .map_err(|error| ConfigurationRefusal::at("apiUrl", error.to_string()))?;
        ConfigurationRefusal::ensure(
            self.host.parse::<std::net::IpAddr>().is_ok(),
            "host",
            "host must be a literal IP address",
        )?;
        ConfigurationRefusal::ensure(
            self.webhook_path.starts_with('/')
                && self.webhook_path != "/health"
                && self
                    .webhook_path
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.".contains(&byte)),
            "webhookPath",
            "webhookPath is a path such as /webhook, other than /health",
        )?;
        for (field, value, minimum) in [
            ("maxPayloadBytes", self.max_payload_bytes, 1),
            ("requestTimeoutMs", self.request_timeout_ms, 1),
            ("headerReadTimeoutMs", self.header_read_timeout_ms, 1),
            ("maxConnections", self.max_connections, 1),
            (
                "deliveryCheckIntervalMs",
                self.delivery_check_interval_ms,
                1,
            ),
            ("eventRetentionMs", self.event_retention_ms, 1),
            ("closedRetentionMs", self.closed_retention_ms, 1),
            ("deliveryRetentionMs", self.delivery_retention_ms, 1),
            (
                "retentionCheckIntervalMs",
                self.retention_check_interval_ms,
                1,
            ),
            ("readConcurrency", self.read_concurrency, 1),
            ("maxPages", self.max_pages, 1),
            ("apiTimeoutMs", self.api_timeout_ms, 1),
            ("snapshotReadTimeoutMs", self.snapshot_read_timeout_ms, 1),
            ("maxJournalBytes", self.max_journal_bytes, 1024 * 1024),
        ] {
            ConfigurationRefusal::ensure(
                value >= minimum,
                field,
                format!("{field} must be at least {minimum}"),
            )?;
        }
        ConfigurationRefusal::ensure(
            self.max_payload_bytes <= DEFAULT_MAX_PAYLOAD_BYTES,
            "maxPayloadBytes",
            "maxPayloadBytes is at most 26214400, GitHub's own limit",
        )?;
        ConfigurationRefusal::ensure(
            self.read_concurrency <= 64,
            "readConcurrency",
            "readConcurrency is at most 64",
        )?;
        ConfigurationRefusal::ensure(
            self.max_connections <= 65_536,
            "maxConnections",
            "maxConnections is at most 65536",
        )?;
        ConfigurationRefusal::ensure(
            self.tls_certificate_pem.is_some() == self.tls_private_key_pem.is_some(),
            "tlsCertificatePem",
            "tlsCertificatePem and tlsPrivateKeyPem go together",
        )?;
        for (index, log) in self.delivery_logs.iter().enumerate() {
            log.validate(index)?;
        }
        Ok(())
    }

    /// The webhook secrets accepted.
    pub fn secrets(&self) -> Vec<&[u8]> {
        std::iter::once(&self.webhook_secret)
            .chain(self.webhook_secret_secondary.as_ref())
            .map(|secret| secret.expose().as_bytes())
            .collect()
    }

    /// Whether the source serves `repository`.
    pub fn serves(&self, repository: &RepositoryName) -> bool {
        drasi_github_common::repository::serves(&self.repositories, repository)
    }
}

/// The published configuration. What identifies the data the source holds
/// (the journal file, the repositories and the API) is `state`; everything
/// else is `runtime`, bound when the source starts. The stream is derived
/// from the graph, and enters no fingerprint.
pub fn definition() -> Schema {
    use ValueType::*;
    let runtime = |field: Field| field.change(ChangeClass::Runtime);
    let integer = |name: &str, description: &str, default: u64, minimum: i64| {
        runtime(
            Field::new(name, Integer, false, description)
                .default(json!(default))
                .minimum(minimum),
        )
    };
    let log = Schema::new([
        Field::new(
            "app",
            Boolean,
            false,
            "The GitHub App's webhook, read with the App's JWT.",
        )
        .default(json!(false)),
        Field::new(
            "repository",
            String,
            false,
            "A repository webhook's repository, owner/name.",
        ),
        Field::new(
            "organization",
            String,
            false,
            "An organization webhook's organization.",
        ),
        Field::new(
            "hookId",
            Integer,
            false,
            "The repository or organization webhook's ID.",
        )
        .minimum(1),
    ]);
    Schema::new([
        Field::new(
            "stream",
            String,
            true,
            "Output stream identifier carried by every emitted change.",
        )
        .derived(DerivedSetting::Stream),
        Field::new(
            "path",
            String,
            true,
            "The journal file: what the source holds of GitHub, its journal of changes and the deliveries it handled. Its directory must exist; the source creates the file.",
        ),
        Field::array(
            "repositories",
            true,
            "The repositories served: owner/name, or owner/* for every repository of an owner. Deliveries for others are acknowledged and ignored.",
            Field::item(String, "owner/name or owner/*."),
        ),
        Field::new(
            "apiUrl",
            String,
            false,
            "The REST API's base URL: https://api.github.com/, or https://<host>/api/v3/ for GitHub Enterprise Server.",
        )
        .default(json!(drasi_github_common::rest::DEFAULT_API_URL)),
        runtime(Field::new("webhookSecret", String, true, "The webhook's secret: every delivery's X-Hub-Signature-256 must be its HMAC.").secret()),
        runtime(Field::new("webhookSecretSecondary", String, false, "A second accepted webhook secret, for rotation without downtime.").secret()),
        runtime(Field::new("token", String, false, "A fixed token for the REST API, such as a fine-grained personal access token, for development. Without it, the identity provider the source is bound to issues its tokens.").secret()),
        runtime(Field::new("host", String, false, "Literal IP address the webhook listener binds.").default(json!("127.0.0.1"))),
        runtime(Field::new("port", Integer, false, "The webhook listener's port; 0 picks a free port.").default(json!(DEFAULT_PORT)).minimum(0).maximum(u64::from(u16::MAX))),
        runtime(Field::new("webhookPath", String, false, "The route GitHub delivers to.").default(json!(DEFAULT_WEBHOOK_PATH))),
        integer("maxPayloadBytes", "The largest delivery accepted, in bytes; larger ones get 413.", DEFAULT_MAX_PAYLOAD_BYTES, 1).maximum(DEFAULT_MAX_PAYLOAD_BYTES),
        integer("requestTimeoutMs", "The deadline for reading and admitting one delivery.", DEFAULT_REQUEST_TIMEOUT_MS, 1),
        integer("headerReadTimeoutMs", "The deadline for a client to send its request headers.", DEFAULT_HEADER_READ_TIMEOUT_MS, 1),
        integer("maxConnections", "Simultaneously open connections; further ones are closed.", DEFAULT_MAX_CONNECTIONS, 1).maximum(65_536),
        runtime(Field::new("tlsCertificatePem", String, false, "Serve the listener over TLS with this PEM certificate chain. Requires tlsPrivateKeyPem.")),
        runtime(Field::new("tlsPrivateKeyPem", String, false, "PEM private key for tlsCertificatePem.").secret()),
        runtime(Field::array(
            "deliveryLogs",
            false,
            "The webhook delivery logs to recover failed deliveries from: {app: true}, {repository, hookId} or {organization, hookId}.",
            Field::item(Object, "One delivery log.").members(log),
        ).default(json!([]))),
        integer("deliveryCheckIntervalMs", "How often the delivery logs are read.", DEFAULT_DELIVERY_CHECK_INTERVAL_MS, 1),
        integer("eventRetentionMs", "How long event nodes stay in the graph after the source admitted them.", DEFAULT_EVENT_RETENTION_MS, 1),
        integer("closedRetentionMs", "How long closed issues and pull requests stay after they close, and completed workflow runs and comments on objects the source does not hold after their last change.", DEFAULT_CLOSED_RETENTION_MS, 1),
        integer("deliveryRetentionMs", "How long handled delivery IDs are remembered, so a redelivery changes nothing.", DEFAULT_DELIVERY_RETENTION_MS, 1),
        integer("retentionCheckIntervalMs", "How often retention runs.", DEFAULT_RETENTION_CHECK_INTERVAL_MS, 1),
        runtime(Field::new("readOnStart", Boolean, false, "Read the current state of every served repository at each start, so changes missed while stopped are seen.").default(json!(true))),
        runtime(Field::new("readComments", Boolean, false, "When reading every repository, read the comments and review comments of its open issues and pull requests (one request per issue or pull request that has some). Turn off for very large repositories: comments then arrive only with deliveries.").default(json!(true))),
        integer("readConcurrency", "How many objects are read from GitHub at once.", DEFAULT_READ_CONCURRENCY, 1).maximum(64),
        integer("maxPages", "The most pages of 100 items one list follows; a longer list fails.", DEFAULT_MAX_PAGES, 1),
        integer("apiTimeoutMs", "The deadline of one REST request.", DEFAULT_API_TIMEOUT_MS, 1),
        integer("snapshotReadTimeoutMs", "How long a query's snapshot waits for the source to read GitHub's current state before it serves what the source holds.", DEFAULT_SNAPSHOT_READ_TIMEOUT_MS, 1),
        integer("maxJournalBytes", "The largest journal, in bytes. While a subscriber runs, deliveries fail (and are recovered later) while it is full; while every subscriber is stopped, its oldest records are released instead.", DEFAULT_MAX_JOURNAL_BYTES, 1024 * 1024),
        runtime(Field::new("stoppedHistoryLimitBytes", Integer, false, "While every subscriber is stopped, the journal keeps at most this many bytes and releases the oldest records beyond it. Absent keeps up to maxJournalBytes.").minimum(0).default_description("maxJournalBytes")),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal() -> Value {
        json!({
            "stream": "github/out", "path": "/tmp/github.redb",
            "repositories": ["acme/widgets", "other/*"], "webhookSecret": "s3cret",
        })
    }

    #[test]
    fn defaults_and_round_trip() {
        let config = GitHubSourceConfig::from_value(&minimal()).unwrap();
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(config.api_url, "https://api.github.com/");
        assert!(config.read_on_start);
        assert!(config.read_comments);
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(GitHubSourceConfig::from_value(&value).unwrap(), config);
        assert!(!format!("{config:?}").contains("s3cret"));
        drasi_plugin_sdk::config::ensure_camel_case(&definition().published()).unwrap();
    }

    #[test]
    fn invalid_settings_are_refused_at_their_field() {
        for (field, value, location) in [
            ("repositories", json!([]), "repositories"),
            ("repositories", json!(["nope"]), "repositories[0]"),
            ("apiUrl", json!("ftp://x/"), "apiUrl"),
            ("host", json!("localhost"), "host"),
            ("webhookPath", json!("hook"), "webhookPath"),
            ("webhookPath", json!("/health"), "webhookPath"),
            ("maxPayloadBytes", json!(30_000_000), "maxPayloadBytes"),
            ("readConcurrency", json!(0), "readConcurrency"),
            ("maxJournalBytes", json!(10), "maxJournalBytes"),
            (
                "deliveryLogs",
                json!([{"app": true, "hookId": 1}]),
                "deliveryLogs[0].hookId",
            ),
            (
                "deliveryLogs",
                json!([{"repository": "a/b"}]),
                "deliveryLogs[0].hookId",
            ),
            (
                "deliveryLogs",
                json!([{"repository": "a/b", "hookId": 0}]),
                "deliveryLogs[0].hookId",
            ),
            (
                "deliveryLogs",
                json!([{"repository": "nope", "hookId": 1}]),
                "deliveryLogs[0].repository",
            ),
            (
                "deliveryLogs",
                json!([{"app": true, "repository": "a/b", "hookId": 1}]),
                "deliveryLogs[0]",
            ),
            ("tlsCertificatePem", json!("pem"), "tlsCertificatePem"),
            ("unknown", json!(1), "unknown"),
        ] {
            let mut config = minimal();
            config[field] = value.clone();
            let error = GitHubSourceConfig::from_value(&config).unwrap_err();
            assert!(
                format!("{error:#}").contains(location),
                "{field}: {value}: {error:#}"
            );
        }
        let mut logs = minimal();
        logs["deliveryLogs"] = json!([{"app": true}, {"repository": "acme/widgets", "hookId": 5}, {"organization": "acme", "hookId": 6}]);
        let config = GitHubSourceConfig::from_value(&logs).unwrap();
        let keys: Vec<String> = config.delivery_logs.iter().map(DeliveryLog::key).collect();
        assert_eq!(keys, vec!["app", "repo:acme/widgets:5", "org:acme:6"]);
        assert_eq!(
            config.delivery_logs[1].path(),
            "repos/acme/widgets/hooks/5/deliveries"
        );
    }
}
