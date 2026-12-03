// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Identity resources and the on-demand credential service bound to
//! components.

#[cfg(test)]
pub(crate) mod tests;

use super::providers::{classify, failure_reason, retryable, ProviderProxy, LOG_TARGET};
use drasi_contracts::sync::MutexExt;
use drasi_lib::graph::{ResourceHandle, ResourceRole};
use drasi_plugin_abi::{self as abi, identity::HostCredentials};
use drasi_plugin_sdk::{
    __host::identity::{decode_credentials, encode_request, CredentialRequest, Credentials},
    __host::metadata::ProviderCategory,
    __host::transport::{self, Failure},
    ActivationCredentialContext,
};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fmt,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

/// At most this many on-demand requests per component are in flight.
pub const MAX_CREDENTIAL_REQUESTS: usize = 4;

/// The typed `identity` dependency of a component: an identity provider
/// plus the fixed context the resource recipe pins. Provider objects never
/// cross the component boundary; components receive only credentials.
pub struct IdentityResource {
    provider: Arc<ProviderProxy>,
    context: BTreeMap<String, String>,
}

impl IdentityResource {
    /// `context` is fixed by the operator: it overrides properties a
    /// component supplies, for example to pin an OAuth `scope`.
    pub fn new(
        provider: Arc<ProviderProxy>,
        context: BTreeMap<String, String>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            provider.category() == ProviderCategory::Identity,
            "an identity resource requires an identity provider"
        );
        CredentialRequest {
            properties: context.clone(),
        }
        .validate()?;
        Ok(Self { provider, context })
    }

    pub fn provider(&self) -> &Arc<ProviderProxy> {
        &self.provider
    }

    pub fn context(&self) -> &BTreeMap<String, String> {
        &self.context
    }

    /// The `Identity` resource handle; its shared identity is the provider.
    pub fn resource(self: Arc<Self>) -> ResourceHandle {
        let provider = self.provider.clone();
        ResourceHandle::new(ResourceRole::Identity, self).with_shared_identity(provider)
    }

    /// Credentials for one request, with the fixed context applied.
    pub async fn request(&self, request: CredentialRequest) -> Result<Credentials, Failure> {
        let mut request = request;
        for (key, value) in &self.context {
            request.properties.insert(key.clone(), value.clone());
        }
        let payload = encode_request(&request)
            .map_err(|error| Failure::new(abi::status::INVALID_ARGUMENT, format!("{error:#}")))?;
        let reply = self.provider.request(&payload).await?;
        decode_credentials(&reply)
            .map_err(|error| Failure::undecodable("invalid provider credentials", &error))
    }

    /// The activation credentials for a component's configured endpoint.
    pub(crate) async fn resolve(
        &self,
        endpoint: &ActivationCredentialContext,
    ) -> anyhow::Result<Credentials> {
        endpoint.validate()?;
        let request = CredentialRequest::new()
            .with("hostname", &endpoint.hostname)
            .with("port", endpoint.port.to_string());
        self.request(request).await.map_err(|failure| {
            log::debug!(
                target: LOG_TARGET,
                "identity provider {} failed: {}",
                self.provider.metadata().implementation.name,
                failure.message
            );
            classify(
                anyhow::anyhow!(
                    "activation identity provider credential resolution failed: {}",
                    failure_reason(&failure)
                ),
                retryable(&failure),
            )
        })
    }
}

impl fmt::Debug for IdentityResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityResource")
            .field("provider", &self.provider.metadata().implementation)
            .field("context", &self.context.keys().collect::<Vec<_>>())
            .finish()
    }
}

struct Fence {
    active: bool,
    runtime: Option<tokio::runtime::Handle>,
    cancelled: tokio_util::sync::CancellationToken,
}

struct State {
    identity: Arc<IdentityResource>,
    component: String,
    fence: Mutex<Fence>,
    in_flight: AtomicUsize,
}

/// The on-demand credential service of one constructed component. Requests
/// succeed only while the component is activated (from START until STOP
/// completes) or during an erasing DISPOSE; otherwise they fail CLOSED.
pub(crate) struct CredentialBinding {
    state: Arc<State>,
}

impl CredentialBinding {
    pub(crate) fn new(identity: Arc<IdentityResource>, component: impl Into<String>) -> Self {
        Self {
            state: Arc::new(State {
                identity,
                component: component.into(),
                fence: Mutex::new(Fence {
                    active: false,
                    runtime: None,
                    cancelled: tokio_util::sync::CancellationToken::new(),
                }),
                in_flight: AtomicUsize::new(0),
            }),
        }
    }

    /// Open the window on the current (host) runtime.
    pub(crate) fn activate(&self) -> anyhow::Result<()> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|error| {
            anyhow::anyhow!("credentials need the owning host runtime: {error}")
        })?;
        let mut fence = self.state.fence.lock_recover();
        if !fence.active {
            fence.cancelled = tokio_util::sync::CancellationToken::new();
        }
        fence.active = true;
        fence.runtime = Some(runtime);
        Ok(())
    }

    /// Close the window; pending requests fail CLOSED.
    pub(crate) fn deactivate(&self) {
        let mut fence = self.state.fence.lock_recover();
        fence.active = false;
        fence.runtime = None;
        fence.cancelled.cancel();
    }

    pub(crate) fn table(&self) -> HostCredentials {
        HostCredentials {
            header: abi::Header::new::<HostCredentials>(),
            context: Arc::as_ptr(&self.state) as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            request: Some(request),
        }
    }
}

impl Drop for CredentialBinding {
    fn drop(&mut self) {
        self.deactivate();
    }
}

unsafe extern "C" fn retain(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::increment_strong_count(context.cast::<State>()) });
}
unsafe extern "C" fn release(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::decrement_strong_count(context.cast::<State>()) });
}

struct InFlight(Arc<State>);
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "C" fn request(
    context: *mut c_void,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("invalid credential request"));
        }
        // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the
        // ABI pairs every retain with one release.
        let state = unsafe {
            Arc::increment_strong_count(context.cast::<State>());
            Arc::from_raw(context.cast::<State>())
        };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let request = drasi_plugin_sdk::__host::identity::decode_request(unsafe {
            transport::borrowed_bytes(input, abi::identity::MAX_REQUEST_BYTES)?
        })
        .map_err(|error| Failure::new(abi::status::INVALID_ARGUMENT, format!("{error:#}")))?;
        let (runtime, cancelled) = {
            let fence = state.fence.lock_recover();
            match (&fence.runtime, fence.active) {
                (Some(runtime), true) => (runtime.clone(), fence.cancelled.clone()),
                _ => return Err(Failure::closed()),
            }
        };
        state
            .in_flight
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_CREDENTIAL_REQUESTS).then_some(count + 1)
            })
            .map_err(|_| Failure::new(abi::status::BUSY, "credential request limit reached"))?;
        let guard = InFlight(state);
        log::debug!(
            target: LOG_TARGET,
            "component {} requests credentials from {} with properties {:?}",
            guard.0.component,
            guard.0.identity.provider().metadata().implementation.name,
            request.properties.keys().collect::<Vec<_>>()
        );
        let mut work = Box::pin(async move {
            let guard = guard;
            tokio::select! {
                biased;
                _ = cancelled.cancelled() => Err(Failure::closed()),
                result = guard.0.identity.request(request) => {
                    let credentials = result.inspect_err(|failure| {
                        log::debug!(
                            target: LOG_TARGET,
                            "credential request of component {} failed: {}",
                            guard.0.component,
                            failure.message
                        );
                    })?;
                    drasi_plugin_sdk::__host::identity::encode_credentials(&credentials)
                        .map_err(|_| Failure::protocol("credentials exceed their bounds"))
                }
            }
        });
        // Timers belong to the host's Tokio instance, not the calling
        // library's independently linked runtime.
        let operation = transport::export_operation(
            std::future::poll_fn(move |context| {
                let _entered = runtime.enter();
                std::future::Future::poll(work.as_mut(), context)
            }),
            None,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}
