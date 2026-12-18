// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The providers extension: secret stores and identity providers behind the
//! polled provider handle. Requests run concurrently up to the factory's
//! declared concurrency; OPEN and CLOSE are exclusive. A panic damages the
//! provider: every later operation except CLOSE fails PANICKED.

use super::*;
use crate::{
    abi::providers::{operation, PluginProviders, ProviderHandle, ProviderVtable},
    metadata::ProviderFactoryMetadata,
    providers::identity::IdentityProvider,
    providers::secret_store::SecretStore,
    providers::{ProviderCreateRequest, ProviderError, ProviderFactory},
};
use drasi_contracts::sync::MutexExt;

pub(super) static EXTENSION: PluginProviders = PluginProviders {
    header: Header::new::<PluginProviders>(),
    factories: Some(factories),
    validate: Some(validate),
    create: Some(create),
};

static PROVIDER_VTABLE: ProviderVtable = ProviderVtable {
    header: Header::new::<ProviderVtable>(),
    release: Some(release),
    begin: Some(begin),
};

unsafe extern "C" fn factories(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        crate::providers::encode_metadata(&state.definition.provider_metadata)
            .map_err(Failure::from)
    })
}

/// A refusal of a provider configuration: structured, naming the refused
/// setting when the factory's error names one, so the Host can place it.
fn invalid(error: anyhow::Error) -> Failure {
    let mut failure = Failure::refused(drasi_contracts::ConfigurationRefusal::from_error(&error));
    failure.message = drasi_contracts::ErrorChain(&error).to_string();
    failure
}

/// Returns the factory and its validated request for one creation input.
unsafe fn creation(
    state: &PluginState,
    index: u32,
    input: BorrowedBytes,
) -> Result<
    (
        &ProviderFactory,
        &ProviderFactoryMetadata,
        ProviderCreateRequest,
    ),
    Failure,
> {
    let index = index as usize;
    let (factory, metadata) = state
        .definition
        .providers
        .get(index)
        .zip(state.definition.provider_metadata.get(index))
        .ok_or_else(|| Failure::protocol("unknown provider factory"))?;
    // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
    // `borrowed_bytes` enforces the size bound.
    let request = crate::providers::decode_create_request(unsafe {
        transport::borrowed_bytes(input, abi::providers::MAX_CREATE_BYTES)?
    })
    .map_err(|error| Failure::undecodable("invalid provider creation request", &error))?;
    request.validate(metadata).map_err(invalid)?;
    match factory {
        ProviderFactory::SecretStore(factory) => factory.validate(&request),
        ProviderFactory::IdentityProvider(factory) => factory.validate(&request),
        #[cfg(feature = "state-stores")]
        ProviderFactory::StateStore(_) => {
            return Err(Failure::protocol("state stores are in-process only"))
        }
    }
    .map_err(invalid)?;
    Ok((factory, metadata, request))
}

unsafe extern "C" fn validate(state: *mut c_void, index: u32, input: BorrowedBytes) -> Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        unsafe { creation(state, index, input) }.map(|_| ())
    })
}

unsafe extern "C" fn create(
    state: *mut c_void,
    index: u32,
    input: BorrowedBytes,
    out: *mut ProviderHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let (factory, metadata, request) = unsafe { creation(state, index, input)? };
        let instance = match factory {
            ProviderFactory::SecretStore(factory) => {
                Instance::SecretStore(factory.create(&request).map_err(invalid)?)
            }
            ProviderFactory::IdentityProvider(factory) => {
                Instance::Identity(factory.create(&request).map_err(invalid)?)
            }
            #[cfg(feature = "state-stores")]
            ProviderFactory::StateStore(_) => {
                return Err(Failure::protocol("state stores are in-process only"))
            }
        };
        let provider = Arc::new(Provider {
            instance,
            permits: Arc::new(tokio::sync::Semaphore::new(
                metadata.max_concurrency() as usize
            )),
            concurrency: metadata.max_concurrency(),
            phase: Mutex::new(Phase::Created),
            damaged: Arc::new(transport::PanicState::default()),
            io: state.io.clone(),
        });
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                ProviderHandle {
                    state: Box::into_raw(Box::new(provider)).cast(),
                    vtable: &PROVIDER_VTABLE,
                },
            )
        }
    })
}

enum Instance {
    SecretStore(Arc<dyn SecretStore>),
    Identity(Arc<dyn IdentityProvider>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Created,
    Opening,
    Open,
    /// OPEN failed: only CLOSE remains.
    Failed,
    Closing,
    Closed,
}

struct Provider {
    instance: Instance,
    permits: Arc<tokio::sync::Semaphore>,
    concurrency: u32,
    phase: Mutex<Phase>,
    damaged: Arc<transport::PanicState>,
    io: Arc<crate::io_runtime::PluginIo>,
}

impl Provider {
    fn set_phase(&self, phase: Phase) {
        *self.phase.lock_recover() = phase;
    }

    /// Moves to `next` when the current phase allows `code`.
    fn enter(&self, code: u32) -> Result<(), Failure> {
        let mut phase = self.phase.lock_recover();
        if self.damaged.is_damaged() && code != operation::CLOSE {
            return Err(Failure::panicked());
        }
        *phase = match (code, *phase) {
            (_, Phase::Closing | Phase::Closed) => return Err(Failure::closed()),
            (operation::OPEN, Phase::Created) => Phase::Opening,
            (operation::OPEN, _) => {
                return Err(Failure::protocol(
                    "provider OPEN runs once, before requests",
                ))
            }
            (operation::REQUEST, Phase::Open) => Phase::Open,
            (operation::REQUEST, Phase::Created) => {
                return Err(Failure::protocol(
                    "provider requests are refused until OPEN succeeds",
                ))
            }
            (operation::REQUEST, Phase::Failed) => return Err(Failure::closed()),
            (operation::REQUEST, _) => {
                return Err(Failure::new(abi::status::BUSY, "provider is opening"))
            }
            (operation::CLOSE, Phase::Opening) => {
                return Err(Failure::new(abi::status::BUSY, "provider is opening"))
            }
            (operation::CLOSE, _) => Phase::Closing,
            _ => return Err(Failure::protocol("unknown provider operation")),
        };
        Ok(())
    }
}

fn provider_failure(error: anyhow::Error) -> Failure {
    match error.downcast::<ProviderError>() {
        Ok(error) => error.into_failure(),
        Err(error) => Failure::from(error),
    }
}

async fn secret(store: &dyn SecretStore, payload: &[u8]) -> Result<Vec<u8>, Failure> {
    let request = crate::providers::secret_store::decode_request(payload).map_err(|error| {
        ProviderError::invalid(transport::undecodable("invalid secret request", &error))
            .into_failure()
    })?;
    let value = store
        .get_secret(&request.name)
        .await
        .map_err(ProviderError::into_failure)?;
    crate::providers::secret_store::encode_reply(value)
        .map_err(|_| ProviderError::invalid("secret reply exceeds its bounds").into_failure())
}

async fn credentials(provider: &dyn IdentityProvider, payload: &[u8]) -> Result<Vec<u8>, Failure> {
    let request = crate::providers::identity::decode_request(payload).map_err(|error| {
        ProviderError::invalid(transport::undecodable("invalid credential request", &error))
            .into_failure()
    })?;
    let credentials = provider
        .get_credentials(&request)
        .await
        .map_err(ProviderError::into_failure)?;
    crate::providers::identity::encode_credentials(&credentials)
        .map_err(|_| ProviderError::invalid("credentials exceed their bounds").into_failure())
}

unsafe extern "C" fn begin(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let provider = unsafe { state_ref::<Arc<Provider>>(raw)? }.clone();
        let limit = match (&provider.instance, code) {
            (Instance::SecretStore(_), operation::REQUEST) => abi::secret_store::MAX_REQUEST_BYTES,
            (Instance::Identity(_), operation::REQUEST) => abi::identity::MAX_REQUEST_BYTES,
            _ => 0,
        };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let payload = unsafe { transport::borrowed_bytes(input, limit)? }.to_vec();
        let runtime = provider.io.runtime()?;
        let damaged = provider.damaged.clone();
        let operation = match code {
            operation::OPEN => {
                provider.enter(code)?;
                let permits = provider
                    .permits
                    .clone()
                    .try_acquire_many_owned(provider.concurrency)
                    .map_err(|_| Failure::protocol("provider OPEN overlaps a request"))?;
                transport::export_component_operation(
                    async move {
                        let _permits = permits;
                        let result = match &provider.instance {
                            Instance::SecretStore(store) => store.open().await,
                            Instance::Identity(identity) => identity.open().await,
                        };
                        provider.set_phase(if result.is_ok() {
                            Phase::Open
                        } else {
                            Phase::Failed
                        });
                        result.map(|_| Vec::new()).map_err(provider_failure)
                    },
                    Some(runtime),
                    damaged,
                    false,
                )
            }
            operation::REQUEST => {
                provider.enter(code)?;
                let permit = provider.permits.clone().try_acquire_owned().map_err(|_| {
                    Failure::new(abi::status::BUSY, "provider request limit reached")
                })?;
                transport::export_component_operation(
                    async move {
                        let _permit = permit;
                        match &provider.instance {
                            Instance::SecretStore(store) => secret(store.as_ref(), &payload).await,
                            Instance::Identity(identity) => {
                                credentials(identity.as_ref(), &payload).await
                            }
                        }
                    },
                    Some(runtime),
                    damaged,
                    false,
                )
            }
            operation::CLOSE => {
                provider.enter(code)?;
                transport::export_component_operation(
                    async move {
                        let _all = provider
                            .permits
                            .clone()
                            .acquire_many_owned(provider.concurrency)
                            .await
                            .map_err(|_| Failure::closed())?;
                        let result = match &provider.instance {
                            Instance::SecretStore(store) => store.close().await,
                            Instance::Identity(identity) => identity.close().await,
                        };
                        provider.set_phase(Phase::Closed);
                        provider.permits.close();
                        result.map(|_| Vec::new()).map_err(provider_failure)
                    },
                    Some(runtime),
                    damaged,
                    true,
                )
            }
            _ => return Err(Failure::protocol("unknown provider operation")),
        };
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

unsafe extern "C" fn release(state: *mut c_void) {
    // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state, and
    // the ABI calls release exactly once.
    transport::drop_boundary(|| unsafe { drop(Box::from_raw(state.cast::<Arc<Provider>>())) });
}
