// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin's owned-state inventory, for DrasiLib's orphan pruning: the
//! live component's configuration as a creation request, through the
//! factory's `owned state` table. The plugin's call blocks for its I/O, so
//! the calling worker is handed off while it runs.

use super::*;
use drasi_lib::graph::{OwnedStateEntry, OwnedStateQuery, OwnedStateReach};

impl PluginComponentFactory {
    fn owned_state_request(&self, reach: &OwnedStateReach) -> CreateRequest {
        self.request(
            reach.component_id.clone(),
            reach.configuration.clone(),
            Some(Scope {
                instance_id: reach.instance_id.clone(),
                graph_id: reach.graph_id.clone(),
                generation: 0,
            }),
            Vec::new(),
        )
    }

    /// Calls one callback of the table with `input`, off the asynchronous
    /// workers when the runtime has others.
    fn call_owned_state(
        &self,
        callback: impl Fn(
            &abi::owned_state::PluginOwnedState,
        ) -> Option<
            unsafe extern "C" fn(*mut std::ffi::c_void, abi::BorrowedBytes) -> abi::Reply,
        >,
        input: &[u8],
    ) -> anyhow::Result<Vec<u8>> {
        let table = self
            .extensions
            .owned_state
            .as_ref()
            .context("factory has no owned-state inventory")?;
        let function = callback(table)
            .context("plugin callback table lacks an entry it was validated to have")?;
        let call = || {
            // SAFETY: the callback table was validated when it was bound and the factory
            // handle stays owned while `self` is borrowed; the call follows the callback's
            // ABI contract.
            unsafe {
                drasi_plugin_sdk::__host::transport::take_reply(function(
                    self.raw.state,
                    abi::BorrowedBytes::new(input),
                ))
            }
        };
        let reply =
            match tokio::runtime::Handle::try_current().map(|handle| handle.runtime_flavor()) {
                Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(call),
                _ => call(),
            };
        Ok(reply?.to_vec())
    }
}

#[async_trait]
impl drasi_lib::graph::OwnedStateInventory for PluginComponentFactory {
    async fn list(
        &self,
        reach: &OwnedStateReach,
        query: &OwnedStateQuery,
    ) -> anyhow::Result<Vec<OwnedStateEntry>> {
        let request = wire::encode(&wire::OwnedStateList {
            create: self.owned_state_request(reach),
            query: query.clone(),
        })?;
        let reply = self.call_owned_state(|table| table.list, &request)?;
        wire::decode(&reply)
    }

    async fn erase(&self, reach: &OwnedStateReach, entry: &OwnedStateEntry) -> anyhow::Result<()> {
        let request = wire::encode(&wire::OwnedStateErase {
            create: self.owned_state_request(reach),
            entry: entry.clone(),
        })?;
        self.call_owned_state(|table| table.erase, &request)?;
        Ok(())
    }
}
