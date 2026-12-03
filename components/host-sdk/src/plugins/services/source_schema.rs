// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::plugins::proxy::{plugin_operation_cause, RemoteComponent};
use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_lib::graph::{decode_bounded_messagepack, ComponentRole, SourceSchemaReader};
use drasi_plugin_abi::{self as abi, source_schema::*};
use drasi_plugin_sdk::__host::transport::{
    take_reply, take_status, Failure, OperationCancellation, OperationFuture,
};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::watch;

pub(crate) struct PluginSourceSchemaReader {
    component: Weak<RemoteComponent>,
    extension: PluginSourceSchema,
    retired: watch::Sender<bool>,
    generation: watch::Sender<u64>,
    operations: Mutex<Vec<OperationCancellation>>,
}

impl PluginSourceSchemaReader {
    pub(crate) fn bind(
        component: &Arc<RemoteComponent>,
        extension: PluginSourceSchema,
        role: ComponentRole,
    ) -> anyhow::Result<Option<Arc<Self>>> {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let bytes = unsafe {
            take_reply(extension.supported.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(component.state()))
            .map_err(plugin_operation_cause)?
        };
        let supported: bool = decode_bounded_messagepack(&bytes, 16)?;
        if !supported {
            return Ok(None);
        }
        anyhow::ensure!(
            role == ComponentRole::Source,
            "data schema reader requires a source component"
        );
        Ok(Some(Arc::new(Self {
            component: Arc::downgrade(component),
            extension,
            retired: watch::channel(false).0,
            generation: watch::channel(0).0,
            operations: Mutex::new(Vec::new()),
        })))
    }

    pub(crate) fn advance(&self) {
        self.cancel_operations();
        self.generation.send_modify(|generation| {
            *generation = generation.wrapping_add(1);
        });
    }

    pub(crate) fn retire(&self) {
        self.cancel_operations();
        self.retired.send_replace(true);
    }

    fn track(&self, operation: &OperationFuture) {
        let mut operations = self.operations.lock_recover();
        operations.retain(OperationCancellation::is_active);
        operations.push(operation.cancellation());
    }

    fn cancel_operations(&self) {
        let operations = std::mem::take(&mut *self.operations.lock_recover());
        for operation in operations {
            let _ = operation.cancel();
        }
    }

    fn check_active(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!*self.retired.borrow(), "source schema owner was retired");
        Ok(())
    }
}

#[async_trait]
impl SourceSchemaReader for PluginSourceSchemaReader {
    async fn describe_schema(&self) -> anyhow::Result<Option<drasi_lib::schema::SourceSchema>> {
        self.check_active()?;
        let mut retired = self.retired.subscribe();
        let mut generation = self.generation.subscribe();
        generation.borrow_and_update();
        self.check_active()?;
        let component = self
            .component
            .upgrade()
            .context("source schema owner was retired")?;
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        let operation = unsafe {
            let mut raw = abi::OperationHandle::null();
            take_status(self.extension.begin.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(component.state(), &mut raw))
            .map_err(plugin_operation_cause)?;
            OperationFuture::new(raw).map_err(plugin_operation_cause)?
        };
        self.track(&operation);
        let bytes = tokio::select! {
            biased;
            _ = retired.changed() => return Err(plugin_operation_cause(Failure::closed())),
            _ = generation.changed() => return Err(plugin_operation_cause(Failure::closed())),
            result = operation => result.map_err(plugin_operation_cause)?,
        };
        self.check_active()?;
        Ok(decode_bounded_messagepack(&bytes, MAX_SCHEMA_BYTES)?)
    }
}
