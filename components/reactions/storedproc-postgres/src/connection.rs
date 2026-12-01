// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Opens the activation's PostgreSQL sessions.

use crate::config::{PostgresStoredProcConfig, TlsMode};
use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::workers::spawn_component_worker;
use drasi_network_common::client_tls::ServerVerification;
pub use drasi_postgres_common::storedproc::session::ConnectError;
use drasi_postgres_common::storedproc::session::{Driver, PgSession};
use drasi_storedproc_common::driver::Connector;
use std::fmt;
use tokio_postgres::{Client, NoTls};
use tokio_postgres_rustls::MakeRustlsConnect;

/// The fixed `application_name`, so operators can find the sink's sessions.
pub const APPLICATION_NAME: &str = "drasi-plugin-storedproc-postgres";

pub(crate) type DriverResult = Result<(), tokio_postgres::Error>;

/// A user/password pair used for this activation: the configured one, or
/// host activation credentials that replace it.
#[derive(Clone)]
pub struct Login {
    pub user: String,
    pub password: String,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Login([REDACTED])")
    }
}

/// Opens sessions for one activation: the configuration's endpoint with
/// the activation's login, bound to this sink's owner and progress table.
pub struct PgConnector {
    config: PostgresStoredProcConfig,
    login: Login,
    owner: String,
}

impl PgConnector {
    pub fn new(config: PostgresStoredProcConfig, login: Login, owner: String) -> Self {
        Self {
            config,
            login,
            owner,
        }
    }

    /// Settings read per connection (in-place updates).
    pub fn set_config(&mut self, config: PostgresStoredProcConfig) {
        self.config = config;
    }

    /// One connection attempt, bounded by `connectTimeoutMs`.
    async fn open(&self) -> Result<(Client, Driver), ConnectError> {
        let config = &self.config;
        let mut settings = tokio_postgres::Config::new();
        settings
            .host(&config.host)
            .port(config.port)
            .dbname(&config.database)
            .user(&self.login.user)
            .password(&self.login.password)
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

/// rustls with the ring provider, verifying the server against the system
/// roots plus `tlsCaPem` and presenting the configured client identity.
fn tls_connector(config: &PostgresStoredProcConfig) -> anyhow::Result<MakeRustlsConnect> {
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
        log::warn!("PostgreSQL sink connection ended: {error}");
    }
    result
}
