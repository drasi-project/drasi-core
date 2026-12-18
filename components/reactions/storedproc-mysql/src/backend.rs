// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What MySQL contributes to the shared stored-procedure reaction
//! (`drasi_storedproc_common::reaction`): the configuration, the endpoint login,
//! the connector with the session KILL proof, and positional `?` parameters.

use crate::{config::MySqlStoredProcReactionConfig, management, MYSQL_STOREDPROC_KIND};
use anyhow::Result;
use async_trait::async_trait;
use drasi_mysql_common::{
    capture::{MySqlConnectionConfig, ServerVerification},
    storedproc::{
        connection::Endpoint,
        parameter,
        session::{quoted, CleanupPending, Effect, MySqlConnector, MySqlSession, Timeouts},
    },
};
use drasi_plugin_sdk::contracts::{ReactionOutputs, SecretString};
use drasi_plugin_sdk::{config::Schema, update_planning::BoundaryPlanner, Credentials};
use drasi_reaction_common::OperationType;
use drasi_storedproc_common::{Settings, StoredProcBackend};
use drasi_template_common::{BoundCommand, Placeholder};
use serde_json::Value;
use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

/// The MySQL backend of the stored-procedure reaction.
pub struct MySql;

fn timeouts(config: &MySqlStoredProcReactionConfig) -> Timeouts {
    Timeouts {
        connect: Duration::from_millis(config.connect_timeout_ms),
        command: Duration::from_millis(config.command_timeout_ms),
        shutdown: Duration::from_millis(config.shutdown_timeout_ms),
    }
}

/// Returns the endpoint of `config` with an account.
pub fn endpoint(
    config: &MySqlStoredProcReactionConfig,
    user: String,
    password: SecretString,
) -> Result<Endpoint> {
    Endpoint::new(
        MySqlConnectionConfig {
            host: config.host.clone(),
            port: config.port,
            database: config.database.clone(),
            user,
            password,
            ssl_mode: config.ssl_mode,
            tls_verify: ServerVerification::Full,
            tls_ca_pem: config.tls_ca_pem.clone(),
            tls_client_cert_pem: config.tls_client_certificate_pem.clone(),
            tls_client_key_pem: config.tls_client_private_key_pem.clone(),
            // A SQL session never registers as a replica; the shared
            // connection settings require these binlog-only values.
            server_id: NonZeroU32::MAX,
            heartbeat_interval_ms: NonZeroU64::MAX,
        },
        config.max_protocol_bytes,
    )
}

#[async_trait]
impl StoredProcBackend for MySql {
    type Config = MySqlStoredProcReactionConfig;
    type Login = Endpoint;
    type Session = MySqlSession;
    type Connector = MySqlConnector;

    const NAME: &'static str = "MySQL reaction";
    const IMPLEMENTATION: &'static str = MYSQL_STOREDPROC_KIND;
    const PLACEHOLDER: Placeholder = Placeholder::Question;

    fn definition() -> Schema {
        crate::config::definition()
    }

    fn parse(value: &Value, credentials_bound: bool) -> Result<MySqlStoredProcReactionConfig> {
        MySqlStoredProcReactionConfig::parse_with_activation_credentials(
            value.clone(),
            credentials_bound,
        )
    }

    fn settings(config: &MySqlStoredProcReactionConfig) -> Settings<'_> {
        Settings {
            host: &config.host,
            port: config.port,
            database: &config.database,
            progress_table: &config.progress_table,
            outputs: &config.outputs,
            delivery_guarantee: config.delivery_guarantee,
            on_permanent_failure: config.on_permanent_failure,
            max_streams: config.max_streams,
            command_timeout_ms: config.command_timeout_ms,
            connect_timeout_ms: config.connect_timeout_ms,
            shutdown_timeout_ms: config.shutdown_timeout_ms,
        }
    }

    fn validate_outputs(
        config: &MySqlStoredProcReactionConfig,
        outputs: &ReactionOutputs,
    ) -> Result<()> {
        config.validate_outputs(outputs)
    }

    fn templates(config: &MySqlStoredProcReactionConfig) -> Vec<(String, &str)> {
        config.located_templates()
    }

    fn template<'a>(
        config: &'a MySqlStoredProcReactionConfig,
        alias: &str,
        operation: OperationType,
    ) -> Option<&'a str> {
        config.template(alias, operation)
    }

    fn command(command: BoundCommand) -> Result<Effect> {
        Ok(Effect {
            sql: command.sql.trim().to_owned(),
            parameters: command.parameters.iter().map(parameter).collect(),
        })
    }

    /// Bound activation credentials are required; without a binding the
    /// configured account is used and credentials are refused.
    fn login(
        config: &MySqlStoredProcReactionConfig,
        credentials: Option<Credentials>,
        credentials_bound: bool,
    ) -> Result<Endpoint> {
        match (credentials_bound, credentials) {
            (true, Some(credentials)) => {
                credentials.validate()?;
                let (user, password) = credentials.try_into_auth_pair()?;
                endpoint(config, user, password.into())
            }
            (true, None) => {
                anyhow::bail!("MySQL reaction requires its bound activation credentials")
            }
            (false, Some(_)) => {
                anyhow::bail!("MySQL reaction has no activation credential binding")
            }
            (false, None) => endpoint(config, config.user.clone(), config.password.clone()),
        }
    }

    fn connector(
        config: &MySqlStoredProcReactionConfig,
        login: &Endpoint,
        owner: &str,
    ) -> Result<MySqlConnector> {
        MySqlConnector::new(
            login.clone(),
            owner.to_owned(),
            config.database.clone(),
            config.progress()?,
            timeouts(config),
        )
    }

    fn plan(
        planner: &mut BoundaryPlanner,
        current: &MySqlStoredProcReactionConfig,
        proposed: &MySqlStoredProcReactionConfig,
    ) {
        management::fields(planner, current, proposed);
    }

    fn erase_statements(config: &MySqlStoredProcReactionConfig, owner: &str) -> Result<String> {
        let table = config.progress()?;
        Ok(format!(
            "DELETE FROM {} WHERE owner = '{owner}'; DELETE FROM {} WHERE owner = '{owner}';",
            quoted(&table.dead_letter(), &config.database),
            quoted(&table, &config.database)
        ))
    }

    /// Timeouts are read per session and per command: nothing reconnects.
    fn reconnects(
        _current: &MySqlStoredProcReactionConfig,
        _proposed: &MySqlStoredProcReactionConfig,
    ) -> bool {
        false
    }

    fn reconfigure(
        connector: &mut MySqlConnector,
        proposed: &MySqlStoredProcReactionConfig,
        _login: &Endpoint,
        _owner: &str,
    ) -> Result<()> {
        connector.set_timeouts(timeouts(proposed));
        Ok(())
    }

    fn cleanup_pending(connector: &MySqlConnector) -> bool {
        connector.cleanup_pending()
    }

    async fn retire(connector: &mut MySqlConnector, budget: Duration) -> Result<()> {
        connector.retire(budget).await
    }

    /// An unproven session KILL is retried by the host's lifecycle policy.
    fn retryable(error: &anyhow::Error) -> bool {
        error.chain().any(|cause| cause.is::<CleanupPending>())
    }
}
