// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Factories: factory state, configuration validation and the factory vtable.

use super::*;

pub(super) struct FactoryState {
    pub(super) plugin: Arc<PluginState>,
    pub(super) index: usize,
}

pub(super) fn factory_configuration_details(
    state: &FactoryState,
) -> Option<&crate::config::PublishedDetails> {
    let metadata = &state.plugin.definition.metadata.factories[state.index];
    state
        .plugin
        .definition
        .configurations
        .factories
        .iter()
        .find(|configuration| configuration.implementation == metadata.implementation)
        .map(|configuration| &configuration.details)
}

pub(super) fn validate_create_request(
    state: &FactoryState,
    request: &CreateRequest,
) -> anyhow::Result<()> {
    let metadata = &state.plugin.definition.metadata.factories[state.index];
    anyhow::ensure!(
        !request.activation_credentials_bound
            || metadata.capabilities.services.activation_credentials,
        "factory does not declare activation credentials"
    );
    if let Some(directive) = &request.update_directive {
        directive.validate()?;
        anyhow::ensure!(
            metadata
                .capabilities
                .update_modes
                .contains(&crate::contracts::ComponentUpdateMode::Recreate),
            "factory does not declare reconstruction update support"
        );
    }
    anyhow::ensure!(
        request.implementation == metadata.implementation
            && request.configuration_version == metadata.configuration_version,
        "implementation/configuration version mismatch"
    );
    let configuration = || -> anyhow::Result<()> {
        metadata.configuration.validate(&request.configuration)?;
        if let Some(details) = factory_configuration_details(state) {
            details.validate(&request.configuration)?;
        }
        Ok(())
    };
    configuration().map_err(|error| {
        crate::contracts::ClassifiedError::new(crate::contracts::FailureKind::Configuration, error)
    })?;
    Ok(())
}
pub(super) unsafe extern "C" fn get_factory(
    state: *mut c_void,
    index: u32,
    out: *mut abi::FactoryHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let plugin = unsafe { state_ref::<Arc<PluginState>>(state)? };
        if index as usize >= plugin.definition.factories.len() {
            return Err(Failure::new(
                abi::status::INVALID_ARGUMENT,
                "unknown factory index",
            ));
        }
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                abi::FactoryHandle {
                    state: Box::into_raw(Box::new(FactoryState {
                        plugin: plugin.clone(),
                        index: index as usize,
                    }))
                    .cast(),
                    vtable: &FACTORY_VTABLE,
                },
            )
        }
    })
}
pub(super) unsafe extern "C" fn validate_record(
    state: *mut c_void,
    input: BorrowedBytes,
) -> Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let plugin = unsafe { state_ref::<Arc<PluginState>>(state)? };
        let request: wire::RecordValidation =
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            wire::decode(unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? })
                .map_err(Failure::from)?;
        let schema = plugin
            .definition
            .schemas
            .iter()
            .find(|schema| schema.descriptor() == &request.schema)
            .ok_or_else(|| Failure::protocol("undeclared record schema"))?;
        let identity = request.identity().map_err(Failure::from)?;
        match request.image {
            None => {
                if !request.payload.is_empty() {
                    return Err(Failure::protocol("reference carries record payload"));
                }
                RecordReference::try_new(schema, identity)
                    .map_err(anyhow::Error::from)
                    .map_err(Failure::from)?;
            }
            Some(image) => {
                let image = match image {
                    0 => RecordImage::Full,
                    1 => RecordImage::Patch,
                    2 => RecordImage::Partial,
                    _ => return Err(Failure::protocol("unknown record image")),
                };
                Record::try_new(
                    schema,
                    identity,
                    image,
                    bytes::Bytes::copy_from_slice(&request.payload),
                )
                .map_err(anyhow::Error::from)
                .map_err(Failure::from)?;
            }
        }
        Ok(())
    })
}

pub(super) static FACTORY_VTABLE: abi::FactoryVtable = abi::FactoryVtable {
    header: Header::new::<abi::FactoryVtable>(),
    release: Some(release_factory),
    create: Some(create_component),
    assess: Some(update::assess),
    describe: Some(describe_component),
    validate: Some(validate_component),
};
/// The factory's own configuration check: JSON `null` when it accepts the
/// configuration, else the refusal, naming the setting when the factory does.
pub(super) unsafe extern "C" fn validate_component(
    raw: *mut c_void,
    input: BorrowedBytes,
) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<FactoryState>(raw)? };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let bytes = unsafe { transport::borrowed_bytes(input, abi::MAX_METADATA_BYTES)? };
        let request: crate::wire::ValidateRequest = serde_json::from_slice(bytes)
            .map_err(|error| Failure::protocol(format!("invalid validate request: {error}")))?;
        let metadata = &state.plugin.definition.metadata.factories[state.index];
        if request.request.implementation != metadata.implementation
            || request.request.configuration_version != metadata.configuration_version
        {
            return Err(Failure::protocol(
                "implementation/configuration version mismatch",
            ));
        }
        let refusal = state.plugin.definition.factories[state.index]
            .validate(&request)
            .err()
            .map(|error| crate::contracts::ConfigurationRefusal::from_error(&error));
        let bytes = serde_json::to_vec(&refusal)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)?;
        if bytes.len() > abi::MAX_METADATA_BYTES {
            return Err(Failure::protocol("refusal exceeds size limit"));
        }
        Ok(bytes)
    })
}
pub(super) unsafe extern "C" fn describe_component(
    raw: *mut c_void,
    input: BorrowedBytes,
) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<FactoryState>(raw)? };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let bytes = unsafe { transport::borrowed_bytes(input, abi::MAX_METADATA_BYTES)? };
        let request: crate::wire::DescribeRequest = serde_json::from_slice(bytes)
            .map_err(|error| Failure::protocol(format!("invalid describe request: {error}")))?;
        let description = state.plugin.definition.factories[state.index]
            .describe(&request)
            .map_err(Failure::from)?;
        description
            .validate(&request.descriptor)
            .map_err(|reason| Failure::protocol(format!("invalid description: {reason}")))?;
        let bytes = serde_json::to_vec(&description)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)?;
        if bytes.len() > abi::MAX_METADATA_BYTES {
            return Err(Failure::protocol("description exceeds size limit"));
        }
        Ok(bytes)
    })
}
pub(super) unsafe extern "C" fn release_factory(state: *mut c_void) {
    // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state, and
    // the ABI calls release exactly once.
    transport::drop_boundary(|| unsafe { drop(Box::from_raw(state.cast::<FactoryState>())) });
}
