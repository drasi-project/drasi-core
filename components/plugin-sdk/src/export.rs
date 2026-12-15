// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin ABI export of a [`PluginDefinition`]: the plugin, factory,
//! component and operation tables `export_plugin!` hands to the Host.

use anyhow::Context as _;

use crate::definition::{Component, CreatedComponent, PluginDefinition, ServiceBindings};
use crate::PluginReaction;
// The export tests construct definitions from the authoring API.
#[cfg(test)]
use crate::{
    definition::Factory, PluginComponent, PluginContinuousModel, PluginService, PluginSource,
};
#[cfg(test)]
use drasi_contracts::PluginIdentity;
use drasi_contracts::{
    BinaryEnvelopeCodec, ComponentRole, ComponentSemanticKind, PortDirection, Record, RecordImage,
    RecordReference, SourceProgressView, WakeupSource,
};
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

mod activation_credentials;
mod bootstrap;
mod bootstrap_coordination;
mod call;
mod delivery_reaction;
mod factory;
mod instance;
mod lifecycle;
mod management;
mod output_follow;
mod output_reads;
mod owned_state;
mod payload;
mod plugin;
mod providers;
mod source_schema;
#[cfg(test)]
mod tests;
mod update;

use bootstrap::*;
use call::*;
use delivery_reaction::*;
use factory::*;
use instance::*;
use lifecycle::{Activation, IndependentGuard, Initialization, Processing, StateAdministration};
use payload::*;
pub use plugin::ExportedPlugin;
use plugin::*;

use crate::{
    abi::{self, BorrowedBytes, Header, Reply, Status},
    metadata::{FactoryMetadata, TARGET},
    services::transaction::RetainedTransaction,
    transport::{self, Failure},
    wire::{self, CreateRequest, InstanceMetadata},
    ControlSender, HostTransactionContext, PluginControlHandler,
};

fn require_output<T>(out: *mut T) -> Result<(), Failure> {
    if out.is_null() {
        Err(Failure::protocol("null output pointer"))
    } else {
        Ok(())
    }
}
unsafe fn state_ref<'a, T>(state: *mut c_void) -> Result<&'a T, Failure> {
    if state.is_null() {
        return Err(Failure::protocol("null handle"));
    }
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps it
    // alive until the release callback, and null is refused.
    Ok(unsafe { &*state.cast::<T>() })
}
unsafe fn copy_input(input: BorrowedBytes) -> Result<Vec<u8>, Failure> {
    // SAFETY: begin returns before its operation runs; the caller's borrow ends there.
    Ok(unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec())
}

#[cfg(test)]
mod definition_tests {
    use super::*;
    use drasi_contracts::{GraphChangeCodec, ImplementationIdentity};

    struct SnapshotFactory;

    impl crate::BootstrapFactory for SnapshotFactory {
        fn metadata(&self) -> crate::BootstrapFactoryMetadata {
            crate::BootstrapFactoryMetadata {
                implementation: ImplementationIdentity::try_new(
                    "test.bootstrap-provider/snapshot",
                    "1",
                )
                .expect("constant identity"),
                configuration_version: 1,
                configuration: crate::config::PublishedSchema::default(),
                source_progress: false,
                independent_state: false,
                pairing: None,
                fingerprint_version: 1,
            }
        }

        fn describe(
            &self,
            _: &serde_json::Value,
        ) -> anyhow::Result<crate::BootstrapOutputDescription> {
            Ok(crate::BootstrapOutputDescription {
                completion: crate::BootstrapCompletionKind::Quiescent,
                pairing: None,
                namespace: crate::ElementNamespace::ServedSource,
                identity: None,
            })
        }

        fn create(
            &self,
            _: &CreateRequest,
            _: &crate::BootstrapSession,
            _: Option<crate::HostSourceProgress>,
        ) -> anyhow::Result<crate::PluginBootstrapProvider> {
            anyhow::bail!("discovery must not construct a snapshot provider")
        }
    }

    fn bootstrap_only() -> anyhow::Result<PluginDefinition> {
        PluginDefinition::new_with_bootstrap(
            "test/bootstrap-only",
            "1",
            Vec::new(),
            vec![Arc::new(SnapshotFactory)],
            vec![GraphChangeCodec::schema()],
        )
    }

    #[test]
    fn bootstrap_only_definitions_keep_real_factory_validation() -> anyhow::Result<()> {
        assert!(PluginDefinition::new("test/empty", "1", Vec::new(), Vec::new()).is_err());
        assert!(PluginDefinition::new_with_bootstrap(
            "test/empty",
            "1",
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .is_err());
        let definition = bootstrap_only()?;
        assert!(definition.metadata.factories.is_empty());
        assert_eq!(definition.bootstrap_metadata.len(), 1);
        definition.bootstrap_metadata[0].validate(&definition.metadata.plugin)?;
        ExportedPlugin::new(definition)?;
        assert!(bootstrap_only()?
            .with_bootstrap_factories(Vec::new())
            .is_err());
        assert!(bootstrap_only()?
            .with_bootstrap_factories(vec![Arc::new(SnapshotFactory), Arc::new(SnapshotFactory),])
            .is_err());
        Ok(())
    }
}
