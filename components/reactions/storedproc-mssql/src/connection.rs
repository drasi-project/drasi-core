// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The connector that opens the reaction's [`TiberiusSession`]s
//! (`drasi_mssql_common::storedproc::session`) with its settings.

use crate::config::MsSqlStoredProcReactionConfig;
use anyhow::Result;
use async_trait::async_trait;
use drasi_mssql_common::storedproc::session::TiberiusSession;
use drasi_storedproc_common::{
    cursor::{valid_owner, ProgressTable},
    driver::Connector,
};
use std::time::Duration;

/// How a session authenticates; shared with the SQL Server source.
pub(crate) use drasi_mssql_common::client::Authentication;

/// Builds the Tiberius configuration for the reaction's settings.
pub(crate) fn tiberius_config(
    config: &MsSqlStoredProcReactionConfig,
    authentication: &Authentication,
) -> tiberius::Config {
    config.connection_settings().tiberius_config(authentication)
}

/// Opens [`TiberiusSession`]s bound to one owner and progress table.
pub struct TiberiusConnector {
    config: tiberius::Config,
    connect_timeout: Duration,
    table: ProgressTable,
    owner: String,
}

impl TiberiusConnector {
    pub fn new(
        config: &MsSqlStoredProcReactionConfig,
        authentication: &Authentication,
        owner: String,
    ) -> Result<Self> {
        anyhow::ensure!(valid_owner(&owner), "invalid destination cursor owner");
        Ok(Self {
            config: tiberius_config(config, authentication),
            connect_timeout: config.connect_timeout(),
            table: config.progress_table()?,
            owner,
        })
    }
}

#[async_trait]
impl Connector for TiberiusConnector {
    type Session = TiberiusSession;

    async fn connect(&mut self) -> Result<TiberiusSession> {
        TiberiusSession::open(
            self.config.clone(),
            self.connect_timeout,
            &self.table,
            self.owner.clone(),
        )
        .await
    }
}
