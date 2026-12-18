// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The bootstrap extension: bootstrap factories, descriptions and provider creation.

use super::*;

pub(super) unsafe extern "C" fn bootstrap_factories(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        crate::bootstrap::encode(&state.definition.bootstrap_metadata).map_err(Failure::from)
    })
}
/// Returns the factory's declared output for one configuration, validated against
/// its metadata before the host sees it.
pub(crate) fn bootstrap_description(
    factory: &crate::BootstrapFactoryEntry,
    metadata: &crate::BootstrapFactoryMetadata,
    configuration: &serde_json::Value,
) -> anyhow::Result<crate::BootstrapOutputDescription> {
    metadata.configuration.validate(configuration)?;
    let description = factory.describe(configuration)?;
    metadata.validate_description(&description)?;
    Ok(description)
}

pub(super) unsafe extern "C" fn describe_bootstrap(
    state: *mut c_void,
    index: u32,
    input: BorrowedBytes,
) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        let metadata = state
            .definition
            .bootstrap_metadata
            .get(index as usize)
            .ok_or_else(|| Failure::protocol("unknown bootstrap factory"))?;
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let configuration: serde_json::Value = crate::bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        let description = bootstrap_description(
            &state.definition.bootstrap_factories[index as usize],
            metadata,
            &configuration,
        )
        .map_err(Failure::from)?;
        crate::bootstrap::encode(&description).map_err(Failure::from)
    })
}

pub(super) unsafe extern "C" fn create_bootstrap(
    state: *mut c_void,
    index: u32,
    input: BorrowedBytes,
    progress: *const abi::recovery::SourceProgress,
    out: *mut abi::bootstrap::BootstrapHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        let metadata = state
            .definition
            .bootstrap_metadata
            .get(index as usize)
            .ok_or_else(|| Failure::protocol("unknown bootstrap factory"))?;
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let crate::BootstrapCreateRequest { request, session } = crate::bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        metadata.validate_request(&request).map_err(Failure::from)?;
        session.validate().map_err(Failure::from)?;
        if metadata.pairing.is_some() {
            return Err(Failure::protocol(
                "bootstrap factory requires its actual source pairing",
            ));
        }
        let entry = &state.definition.bootstrap_factories[index as usize];
        let crate::BootstrapFactoryEntry::Unpaired(factory) = entry else {
            return Err(Failure::protocol(
                "bootstrap factory requires its actual source pairing",
            ));
        };
        let description = bootstrap_description(entry, metadata, &request.configuration)
            .map_err(Failure::from)?;
        if description.namespace == crate::ElementNamespace::ServedSource
            && session.served.is_none()
        {
            return Err(Failure::protocol(
                "bootstrap provider serves a source's namespace but no served source was bound",
            ));
        }
        if metadata.source_progress == progress.is_null() {
            return Err(Failure::protocol(
                "bootstrap source progress binding mismatch",
            ));
        }
        let progress = if progress.is_null() {
            None
        } else {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            let progress = unsafe { crate::HostSourceProgress::from_borrowed(progress) }
                .map_err(Failure::from)?;
            let scope = request
                .scope
                .as_ref()
                .ok_or_else(|| Failure::protocol("bootstrap progress requires graph scope"))?;
            if progress.reader().graph_id() != scope.graph_id {
                return Err(Failure::protocol("bootstrap progress graph scope mismatch"));
            }
            Some(progress)
        };
        let reader = progress.as_ref().map(crate::HostSourceProgress::reader);
        let provider = factory
            .create(&request, &session, progress)
            .map_err(Failure::from)?;
        if provider.completion() != description.completion {
            return Err(Failure::protocol(
                "bootstrap provider does not have its declared completion kind",
            ));
        }
        let declared = provider.recovery_reader();
        if !match (&reader, &declared) {
            (None, None) => true,
            (Some(expected), Some(actual)) => expected.same_owner(actual),
            _ => false,
        } {
            return Err(Failure::protocol(
                "bootstrap did not preserve its bound progress reader",
            ));
        }
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                crate::bootstrap::export_provider(
                    provider,
                    state.codec.clone(),
                    reader,
                    state.io.clone(),
                ),
            )
        }
    })
}
