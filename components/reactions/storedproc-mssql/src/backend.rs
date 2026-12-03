// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What SQL Server contributes to the shared stored-procedure reaction
//! (`drasi_storedproc_common::reaction`): the configuration, SQL or Entra ID
//! authentication, the Tiberius connector and `@Pn` parameters within the
//! RPC parameter limit.

use crate::{
    config::MsSqlStoredProcConfig,
    management,
    connection::{Authentication, TiberiusConnector},
    MSSQL_STOREDPROC,
};
use drasi_mssql_common::storedproc::session::{quoted, TiberiusSession};
use anyhow::{ensure, Result};
use drasi_mssql_common::storedproc::RenderedCommand;
use drasi_plugin_sdk::contracts::ReactionOutputs;
use drasi_plugin_sdk::{config::Schema, update_planning::BoundaryPlanner, Credentials};
use drasi_reaction_common::OperationType;
use drasi_storedproc_common::{Settings, StoredProcBackend};
use drasi_template_common::{BoundCommand, Placeholder};
use serde_json::Value;

/// The SQL Server backend of the stored-procedure reaction.
pub struct MsSql;

impl StoredProcBackend for MsSql {
    type Config = MsSqlStoredProcConfig;
    type Login = Authentication;
    type Session = TiberiusSession;
    type Connector = TiberiusConnector;

    const NAME: &'static str = "SQL Server reaction";
    const IMPLEMENTATION: &'static str = MSSQL_STOREDPROC;
    const PLACEHOLDER: Placeholder = Placeholder::AtP;

    fn definition() -> Schema {
        MsSqlStoredProcConfig::definition()
    }

    /// Literal SQL credentials are required unless the host binds an
    /// activation identity.
    fn parse(value: &Value, credentials_bound: bool) -> Result<MsSqlStoredProcConfig> {
        let config = MsSqlStoredProcConfig::parse(value.clone())?;
        config.validate_credentials(credentials_bound)?;
        Ok(config)
    }

    fn settings(config: &MsSqlStoredProcConfig) -> Settings<'_> {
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

    fn validate_outputs(config: &MsSqlStoredProcConfig, outputs: &ReactionOutputs) -> Result<()> {
        config.validate_outputs(outputs)
    }

    fn templates(config: &MsSqlStoredProcConfig) -> Vec<(String, &str)> {
        config.templates()
    }

    fn template<'a>(
        config: &'a MsSqlStoredProcConfig,
        alias: &str,
        operation: OperationType,
    ) -> Option<&'a str> {
        config.template_for(alias, operation)
    }

    fn command(command: BoundCommand) -> Result<RenderedCommand> {
        RenderedCommand::checked(command)
    }

    /// Provider credentials when an identity is bound (never falling back to
    /// literals), else the literal SQL credentials. A token is a Microsoft
    /// Entra ID access token for `https://database.windows.net/`.
    fn login(
        config: &MsSqlStoredProcConfig,
        credentials: Option<Credentials>,
        credentials_bound: bool,
    ) -> Result<Authentication> {
        let Some(credentials) = credentials else {
            ensure!(
                !credentials_bound,
                "a provider-bound SQL Server reaction cannot fall back to literal credentials"
            );
            return Ok(Authentication::Sql {
                user: config.user.clone(),
                password: config.password.clone().unwrap_or_default(),
            });
        };
        ensure!(
            credentials_bound,
            "SQL Server activation credentials were not bound by the host"
        );
        credentials.validate()?;
        match credentials {
            Credentials::UsernamePassword { username, password } => {
                ensure!(
                    !username.is_empty() && !password.is_empty(),
                    "the identity provider returned an empty SQL login or password"
                );
                Ok(Authentication::Sql {
                    user: username,
                    password: password.into(),
                })
            }
            Credentials::Token { token, .. } => {
                ensure!(
                    !token.is_empty(),
                    "the identity provider returned an empty access token"
                );
                Ok(Authentication::AccessToken {
                    token: token.into(),
                })
            }
            Credentials::Certificate { .. } => {
                anyhow::bail!("SQL Server components do not support certificate credentials")
            }
        }
    }

    fn connector(
        config: &MsSqlStoredProcConfig,
        login: &Authentication,
        owner: &str,
    ) -> Result<TiberiusConnector> {
        TiberiusConnector::new(config, login, owner.to_owned())
    }

    fn plan(
        planner: &mut BoundaryPlanner,
        current: &MsSqlStoredProcConfig,
        proposed: &MsSqlStoredProcConfig,
    ) {
        management::fields(planner, current, proposed);
    }

    fn erase_statements(config: &MsSqlStoredProcConfig, owner: &str) -> Result<String> {
        let table = config.progress_table()?;
        Ok(format!(
            "DELETE FROM {} WHERE owner = N'{owner}'; DELETE FROM {} WHERE owner = N'{owner}';",
            quoted(&table.dead_letter()),
            quoted(&table)
        ))
    }

    /// Both timeouts are connection settings: the idle connection is
    /// replaced and the next operation reconnects.
    fn reconnects(current: &MsSqlStoredProcConfig, proposed: &MsSqlStoredProcConfig) -> bool {
        management::changes_connection_settings(current, proposed)
    }

    fn reconfigure(
        connector: &mut TiberiusConnector,
        proposed: &MsSqlStoredProcConfig,
        login: &Authentication,
        owner: &str,
    ) -> Result<()> {
        *connector = TiberiusConnector::new(proposed, login, owner.to_owned())?;
        Ok(())
    }

    fn starting(config: &MsSqlStoredProcConfig) {
        config
            .connection_settings()
            .warn_about_transport("SQL Server reaction");
    }
}
