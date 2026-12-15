// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQL Server bootstrap providers.
//!
//! - `drasi.bootstrap-provider/mssql-coordinated` ([`coordinated_factory`]) pairs
//!   with a `drasi.source/mssql-changes` source that owns a `barrierTable`, through
//!   its declared coordination protocol. The
//!   source's coordinator opens each provider from the source's own settings,
//!   tables, keys and barrier table, so the provider takes no configuration
//!   and its markers are the ones the source erases.
//! - `drasi.bootstrap-provider/mssql-snapshot` ([`MsSqlSnapshotFactory`]) is a read-only
//!   snapshot in the namespace of the
//!   source it is connected to, with the same flat settings as the source
//!   (no `barrierTable`) plus `labels` and `stopTimeoutMs`.
//!
//! Every provider reads only the tables whose label a query declares. See
//! `README.md` in this crate.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
use anyhow::{ensure, Result};
use drasi_mssql_common::capture::{coordination, provider::SnapshotProvider};
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ElementNamespace, HostSourceProgress,
    PairedBootstrapFactory, PluginBootstrapProvider, PluginDefinition, SubscriberScope,
};
use std::sync::Arc;

mod config;
mod snapshot;

pub use config::{definition, MsSqlBootstrapConfig, MAX_STOP_TIMEOUT_MS};
pub use snapshot::MsSqlSnapshot;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the provider paired with a `drasi.source/mssql-changes` source.
pub const MSSQL_COORDINATED_BOOTSTRAP: &str = "drasi.bootstrap-provider/mssql-coordinated";
/// Factory kind of the read-only snapshot.
pub const MSSQL_SNAPSHOT: &str = "drasi.bootstrap-provider/mssql-snapshot";
/// Creates [`MSSQL_SNAPSHOT`] providers.
pub struct MsSqlSnapshotFactory;

fn snapshot_metadata() -> BootstrapFactoryMetadata {
    BootstrapFactoryMetadata::new(MSSQL_SNAPSHOT, &definition())
}

/// Returns the [`MSSQL_COORDINATED_BOOTSTRAP`] factory, paired with a
/// `drasi.source/mssql-changes` source that owns a `barrierTable`.
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(MSSQL_COORDINATED_BOOTSTRAP, coordination::protocol())
}

/// Returns the plugin definition with every provider factory of this crate,
/// linked statically or exported by the dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![
            Arc::new(coordinated_factory()),
            Arc::new(MsSqlSnapshotFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

impl BootstrapFactory for MsSqlSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        snapshot_metadata()
    }
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        MsSqlBootstrapConfig::from_value(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }
    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> Result<PluginBootstrapProvider> {
        ensure!(
            progress.is_none(),
            "standalone SQL Server snapshots do not own CDC progress"
        );
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        let config = MsSqlBootstrapConfig::from_value(&request.configuration)?;
        let served = session.served()?;
        let inner = SnapshotProvider::read_only(
            served.source.clone(),
            served.stream.clone(),
            config.settings,
            config.labels,
        )?
        .with_labels(session.labels.clone())
        .with_stop_timeout_ms(config.stop_timeout_ms);
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(
            MsSqlSnapshot::new(
                inner,
                SubscriberScope::of_request(request, "SQL Server snapshot")?,
            ),
        )))
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_mssql_common::capture::definition;
    use drasi_plugin_sdk::config::Schema;
    use drasi_plugin_sdk::contracts::ComponentId;
    use drasi_plugin_sdk::contracts::StreamId;
    use drasi_plugin_sdk::ServedSource;

    const SOURCE_ID: &str = "129871df-b1dc-5c0d-aaec-9da46eb3f6b8";

    #[test]
    fn coordinated_provider_is_paired_and_takes_no_configuration() -> Result<()> {
        drasi_plugin_sdk::__host::ExportedPlugin::new(plugin()?)?;
        let factory = coordinated_factory();
        let metadata = factory.metadata();
        assert!(metadata.source_progress);
        assert_eq!(metadata.pairing, Some(coordination::protocol()));
        assert!(
            metadata.configuration.fields.is_empty(),
            "the source owns its settings and barrier table"
        );
        assert!(factory
            .describe(&serde_json::json!({"barrierTable": "dbo.Barrier"}))
            .is_err());
        assert!(!MsSqlSnapshotFactory.metadata().source_progress);
        Ok(())
    }

    fn value() -> serde_json::Value {
        serde_json::json!({
            "host": "no-constructor-io", "database": "d", "user": "reader", "password": "p",
            "tables": ["dbo.Items"]
        })
    }

    fn request(configuration: serde_json::Value) -> Result<CreateRequest> {
        Ok(CreateRequest {
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
            id: ComponentId::try_new("c3f6a5b3-08d4-5c1f-8f61-d10a5e0de2f8")?,
            implementation: MsSqlSnapshotFactory.metadata().implementation,
            configuration_version: 1,
            scope: Some(drasi_plugin_sdk::wire::Scope {
                instance_id: "instance".into(),
                graph_id: "graph".into(),
                generation: 1,
            }),
            configuration,
        })
    }

    fn served() -> Result<BootstrapSession> {
        Ok(BootstrapSession::new(
            Some(ServedSource {
                source: ComponentId::try_new(SOURCE_ID)?,
                stream: StreamId::try_new("items/out")?,
            }),
            None,
        ))
    }

    #[test]
    fn standalone_mode_is_read_only_and_serves_its_relation_source() -> Result<()> {
        let provider = MsSqlSnapshotFactory.create(&request(value())?, &served()?, None)?;
        assert_eq!(provider.completion(), BootstrapCompletionKind::Quiescent);
        assert!(provider.recovery_reader().is_none());
        let mut barrier = value();
        barrier["barrierTable"] = serde_json::json!("dbo.Barrier");
        assert!(MsSqlSnapshotFactory
            .create(&request(barrier)?, &served()?, None)
            .is_err());
        let mut empty = value();
        empty["tables"] = serde_json::json!([]);
        assert!(MsSqlSnapshotFactory
            .create(&request(empty)?, &served()?, None)
            .is_err());
        assert!(MsSqlSnapshotFactory
            .create(&request(value())?, &BootstrapSession::default(), None)
            .is_err());
        for field in ["source", "stream"] {
            let mut retired = value();
            retired[field] = serde_json::json!(SOURCE_ID);
            assert!(
                MsSqlSnapshotFactory.describe(&retired).is_err(),
                "{field} comes from the graph relation"
            );
        }
        Ok(())
    }

    #[test]
    fn configuration_is_flat_and_shares_the_source_settings() -> Result<()> {
        let metadata = MsSqlSnapshotFactory.metadata();
        metadata.configuration.validate(&value())?;
        let secrets: Vec<_> = metadata
            .configuration
            .fields
            .iter()
            .filter(|(_, field)| field.secret)
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(secrets, ["password"], "password is the only secret");
        let source = Schema::new(definition::options());
        for (name, field) in &source.published().fields {
            if name == "barrierTable" {
                assert!(!metadata.configuration.fields.contains_key(name));
                continue;
            }
            assert_eq!(
                metadata
                    .configuration
                    .fields
                    .get(name)
                    .map(|f| (f.value_type, f.secret)),
                Some((field.value_type, field.secret)),
                "{name} is published exactly as the source publishes it"
            );
            assert_eq!(
                definition().details().fields.get(name).map(|f| &f.default),
                source.details().fields.get(name).map(|f| &f.default),
                "{name} has the source's default"
            );
        }
        drasi_plugin_sdk::config::ensure_camel_case(&metadata.configuration)?;
        let mut nested = value();
        nested["tableKeys"] = serde_json::json!([{"table": "dbo.Items", "key_columns": ["id"]}]);
        assert!(
            MsSqlBootstrapConfig::from_value(&nested).is_err(),
            "the shared TableKey accepts only `keyColumns`"
        );
        nested["tableKeys"] =
            serde_json::json!([{"table": "dbo.Items", "keyColumns": ["id"], "extra": 1}]);
        assert!(
            MsSqlBootstrapConfig::from_value(&nested).is_err(),
            "nested keys are refused when unknown"
        );
        let mut retired = value();
        retired["settings"] = serde_json::json!({"connection": {}});
        assert!(MsSqlBootstrapConfig::from_value(&retired).is_err());
        let mut unknown = value();
        unknown["pasword"] = serde_json::json!("x");
        assert!(MsSqlBootstrapConfig::from_value(&unknown).is_err());
        let mut no_password = value();
        no_password.as_object_mut().unwrap().remove("password");
        assert!(
            MsSqlSnapshotFactory
                .create(&request(no_password)?, &served()?, None)
                .is_err(),
            "standalone snapshots have no activation credentials"
        );
        Ok(())
    }

    #[test]
    fn the_labels_are_state_and_the_stop_timeout_is_runtime() {
        use drasi_plugin_sdk::contracts::FingerprintChange::{Runtime, State};
        drasi_plugin_sdk::testing::assert_bootstrap_changes(
            &MsSqlSnapshotFactory,
            &value(),
            &[
                ("/labels", serde_json::json!(["Items"]), State),
                ("/stopTimeoutMs", serde_json::json!(5), Runtime),
            ],
        );
    }
}
