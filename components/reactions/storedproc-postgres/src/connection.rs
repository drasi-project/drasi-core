// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Opens the activation's PostgreSQL sessions.

use crate::config::{PostgresStoredProcReactionConfig, TlsMode};
use anyhow::Context;
use async_trait::async_trait;
use drasi_network_common::client_tls::ServerVerification;
use drasi_plugin_sdk::contracts::{runtime::workers::spawn_component_worker, SecretString};
use drasi_plugin_sdk::log;
pub use drasi_postgres_common::storedproc::session::ConnectError;
use drasi_postgres_common::storedproc::session::{Driver, PgSession};
use drasi_storedproc_common::driver::Connector;
use tokio_postgres::{Client, NoTls};
use tokio_postgres_rustls::MakeRustlsConnect;

/// The fixed `application_name`, so operators can find the reaction's sessions.
pub const APPLICATION_NAME: &str = "drasi-reaction-storedproc-postgres";

pub(crate) type DriverResult = Result<(), tokio_postgres::Error>;

/// A user/password pair used for this activation: the configured one, or
/// host activation credentials that replace it.
#[derive(Clone, Debug)]
pub struct Login {
    pub user: String,
    pub password: SecretString,
}

/// Opens sessions for one activation: the configuration's endpoint with
/// the activation's login, bound to this reaction's owner and progress table.
pub struct PgConnector {
    config: PostgresStoredProcReactionConfig,
    login: Login,
    owner: String,
}

impl PgConnector {
    pub fn new(config: PostgresStoredProcReactionConfig, login: Login, owner: String) -> Self {
        Self {
            config,
            login,
            owner,
        }
    }

    /// Replaces the settings read per connection (in-place updates).
    pub fn set_config(&mut self, config: PostgresStoredProcReactionConfig) {
        self.config = config;
    }

    /// Makes one connection attempt, bounded by `connectTimeoutMs`.
    async fn open(&self) -> Result<(Client, Driver), ConnectError> {
        let config = &self.config;
        let mut settings = tokio_postgres::Config::new();
        settings
            .host(&config.host)
            .port(config.port)
            .dbname(&config.database)
            .user(&self.login.user)
            .password(self.login.password.expose())
            .application_name(APPLICATION_NAME)
            .options(format!(
                "-c statement_timeout={}",
                config.command_timeout_ms
            ));
        let limit = config.connect_timeout();
        let timed_out = || {
            ConnectError::transient(anyhow::anyhow!(
                "no connection within {limit:?} (connectTimeoutMs)"
            ))
        };
        Ok(match config.ssl_mode {
            // Configuration validation refuses `prefer`.
            TlsMode::Prefer => {
                return Err(ConnectError::permanent(anyhow::anyhow!(
                    drasi_storedproc_common::settings::PREFER_REFUSED
                )))
            }
            TlsMode::Require => {
                settings.ssl_mode(tokio_postgres::config::SslMode::Require);
                let connector = tls_connector(config).map_err(ConnectError::permanent)?;
                let (client, connection) = tokio::time::timeout(limit, settings.connect(connector))
                    .await
                    .map_err(|_| timed_out())?
                    .map_err(ConnectError::classify)?;
                (client, spawn_component_worker(drive(connection)))
            }
            TlsMode::Disable => {
                settings.ssl_mode(tokio_postgres::config::SslMode::Disable);
                let (client, connection) = tokio::time::timeout(limit, settings.connect(NoTls))
                    .await
                    .map_err(|_| timed_out())?
                    .map_err(ConnectError::classify)?;
                (client, spawn_component_worker(drive(connection)))
            }
        })
    }
}

#[async_trait]
impl Connector for PgConnector {
    type Session = PgSession;

    async fn connect(&mut self) -> anyhow::Result<PgSession> {
        let (client, driver) = self.open().await?;
        PgSession::new(
            client,
            driver,
            self.owner.clone(),
            self.config.table()?,
            self.config.client_command_timeout(),
        )
    }
}

/// Builds the TLS connector: rustls with the ring provider, verifying the
/// server against the system roots plus `tlsCaPem` and presenting the
/// configured client identity.
fn tls_connector(config: &PostgresStoredProcReactionConfig) -> anyhow::Result<MakeRustlsConnect> {
    Ok(MakeRustlsConnect::new(
        config
            .client_tls()
            .client_config(ServerVerification::Full)
            .context("invalid client TLS settings")?,
    ))
}

async fn drive(
    connection: impl std::future::Future<Output = DriverResult> + Send + 'static,
) -> DriverResult {
    let result = connection.await;
    if let Err(error) = &result {
        log::warn!("PostgreSQL reaction connection ended: {error}");
    }
    result
}
