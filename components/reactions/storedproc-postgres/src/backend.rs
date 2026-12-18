// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What PostgreSQL contributes to the shared stored-procedure reaction
//! (`drasi_storedproc_common::reaction`): the configuration, the login, the
//! connector and `$n` placeholders bound as JSON values.

use crate::{
    config::PostgresStoredProcReactionConfig,
    connection::{Login, PgConnector},
    management, POSTGRES_STOREDPROC_KIND,
};
use anyhow::Result;
use drasi_plugin_sdk::contracts::ReactionOutputs;
use drasi_plugin_sdk::{config::Schema, update_planning::BoundaryPlanner, Credentials};
use drasi_postgres_common::storedproc::session::{qualified, PgSession};
use drasi_reaction_common::OperationType;
use drasi_storedproc_common::{reaction::Command, Settings, StoredProcBackend};
use drasi_template_common::{BoundCommand, Placeholder};
use serde_json::Value;

/// The PostgreSQL backend of the stored-procedure reaction.
pub struct Postgres;

impl StoredProcBackend for Postgres {
    type Config = PostgresStoredProcReactionConfig;
    type Login = Login;
    type Session = PgSession;
    type Connector = PgConnector;

    const NAME: &'static str = "PostgreSQL reaction";
    const IMPLEMENTATION: &'static str = POSTGRES_STOREDPROC_KIND;
    const PLACEHOLDER: Placeholder = Placeholder::Dollar;

    fn definition() -> Schema {
        PostgresStoredProcReactionConfig::definition()
    }

    fn parse(value: &Value, _credentials_bound: bool) -> Result<PostgresStoredProcReactionConfig> {
        PostgresStoredProcReactionConfig::parse(value.clone())
    }

    fn settings(config: &PostgresStoredProcReactionConfig) -> Settings<'_> {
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
        config: &PostgresStoredProcReactionConfig,
        outputs: &ReactionOutputs,
    ) -> Result<()> {
        config.validate_outputs(outputs)
    }

    fn templates(config: &PostgresStoredProcReactionConfig) -> Vec<(String, &str)> {
        config.templates()
    }

    fn template<'a>(
        config: &'a PostgresStoredProcReactionConfig,
        alias: &str,
        operation: OperationType,
    ) -> Option<&'a str> {
        config.template(alias, operation)
    }

    fn command(command: BoundCommand) -> Result<Command<Self>> {
        Ok((command.sql, command.parameters))
    }

    /// Host activation credentials replace the configured login for one
    /// activation.
    fn login(
        config: &PostgresStoredProcReactionConfig,
        credentials: Option<Credentials>,
        _credentials_bound: bool,
    ) -> Result<Login> {
        let Some(credentials) = credentials else {
            return Ok(Login {
                user: config.user.clone(),
                password: config.password.clone(),
            });
        };
        credentials.validate()?;
        let (user, password) = credentials.try_into_auth_pair()?;
        anyhow::ensure!(
            !user.is_empty() && !user.contains('\0') && !password.contains('\0'),
            "activation credentials need a nonempty user without NUL"
        );
        Ok(Login {
            user,
            password: password.into(),
        })
    }

    fn connector(
        config: &PostgresStoredProcReactionConfig,
        login: &Login,
        owner: &str,
    ) -> Result<PgConnector> {
        Ok(PgConnector::new(
            config.clone(),
            login.clone(),
            owner.to_owned(),
        ))
    }

    fn plan(
        planner: &mut BoundaryPlanner,
        current: &PostgresStoredProcReactionConfig,
        proposed: &PostgresStoredProcReactionConfig,
    ) {
        management::fields(planner, current, proposed);
    }

    fn erase_statements(config: &PostgresStoredProcReactionConfig, owner: &str) -> Result<String> {
        let table = config.table()?;
        Ok(format!(
            "DELETE FROM {} WHERE owner = '{owner}'; DELETE FROM {} WHERE owner = '{owner}';",
            qualified(&table.dead_letter()),
            qualified(&table)
        ))
    }

    /// The statement bound is a session setting: the next operation
    /// reconnects with it.
    fn reconnects(
        current: &PostgresStoredProcReactionConfig,
        proposed: &PostgresStoredProcReactionConfig,
    ) -> bool {
        current.command_timeout_ms != proposed.command_timeout_ms
    }

    fn reconfigure(
        connector: &mut PgConnector,
        proposed: &PostgresStoredProcReactionConfig,
        _login: &Login,
        _owner: &str,
    ) -> Result<()> {
        connector.set_config(proposed.clone());
        Ok(())
    }
}
