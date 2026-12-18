// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider factories loaded from plugins: secret stores and identity
//! providers behind the providers extension, and in-process index
//! providers. The [`ProviderRegistry`] finds a factory by resource role and kind;
//! management recipes turn its providers into graph resources.

use crate::plugins::library::PluginOwner;
use anyhow::Context as _;
use drasi_lib::graph::{
    ConfigurationResolver, ImplementationIdentity, ResourceCleanup, ResourcePurpose,
};
use drasi_plugin_abi::{
    self as abi,
    providers::{operation, PluginProviders, ProviderHandle, ProviderVtable},
};
use drasi_plugin_sdk::{
    __host::metadata::{ProviderFactoryMetadata, ResourceRole},
    __host::providers::{ProviderCreateRequest, ProviderError, ProviderErrorReason, ProviderScope},
    __host::transport::{
        checked_table, take_reply, take_status, Failure, OperationFuture, ReceivedBytes,
    },
    StateStoreFactory, StateStoreRequest,
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// Deadline of one provider operation.
pub const PROVIDER_DEADLINE: Duration = Duration::from_secs(30);

/// Log target of provider diagnostics. Provider messages are logged only at
/// debug level and never contain resolved values.
pub const LOG_TARGET: &str = "drasi::providers";

/// What a resource of this role is to the components bound to it.
pub fn role_purpose(role: ResourceRole) -> ResourcePurpose {
    match role {
        ResourceRole::SecretStore => ResourcePurpose::SecretStore,
        ResourceRole::IdentityProvider => ResourcePurpose::Identity,
        ResourceRole::StateStore => ResourcePurpose::StateStore,
    }
}

/// The resource role whose providers serve this purpose, if any.
pub fn purpose_role(purpose: ResourcePurpose) -> Option<ResourceRole> {
    match purpose {
        ResourcePurpose::SecretStore => Some(ResourceRole::SecretStore),
        ResourcePurpose::Identity => Some(ResourceRole::IdentityProvider),
        ResourcePurpose::StateStore => Some(ResourceRole::StateStore),
        _ => None,
    }
}

/// The validated provider factories a loaded library publishes.
pub(crate) fn read_factories(
    table: PluginProviders,
    plugin: &Arc<PluginOwner>,
    identity: &drasi_lib::graph::PluginIdentity,
) -> anyhow::Result<Vec<Arc<ProviderFactoryProxy>>> {
    // SAFETY: the callback table was validated when it was bound and its context stays retained
    // until release; the call follows the callback's ABI contract.
    let bytes = unsafe {
        take_reply(table.factories.context(
            "plugin callback table lacks an entry it was validated to have",
        )?(plugin.state()))?
    };
    let metadata = drasi_plugin_sdk::__host::providers::decode_metadata(&bytes)?;
    let mut identities = std::collections::BTreeSet::new();
    metadata
        .into_iter()
        .enumerate()
        .map(|(index, metadata)| {
            metadata.validate(identity)?;
            anyhow::ensure!(
                drasi_plugin_sdk::__host::metadata::provider_abi_category(metadata.role).is_some(),
                "a loaded library cannot publish state stores, which are linked in process"
            );
            anyhow::ensure!(
                identities.insert(metadata.implementation.clone()),
                "duplicate provider factory"
            );
            Ok(Arc::new(ProviderFactoryProxy {
                metadata,
                index: u32::try_from(index)?,
                table,
                plugin: plugin.clone(),
            }))
        })
        .collect()
}

/// A provider factory of a loaded or statically linked plugin, reached
/// through the providers extension.
pub struct ProviderFactoryProxy {
    metadata: ProviderFactoryMetadata,
    index: u32,
    table: PluginProviders,
    plugin: Arc<PluginOwner>,
}
// SAFETY: The extension's callbacks are thread-safe; the plugin owner pins them.
unsafe impl Send for ProviderFactoryProxy {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ProviderFactoryProxy {}

impl ProviderFactoryProxy {
    pub fn metadata(&self) -> &ProviderFactoryMetadata {
        &self.metadata
    }

    /// Pure plugin validation of a creation request. No I/O.
    pub fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        request.validate(&self.metadata)?;
        let bytes = drasi_plugin_sdk::__host::providers::encode_create_request(request)?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(self.table.validate.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.plugin.state(),
                self.index,
                abi::BorrowedBytes::new(&bytes),
            ))?
        };
        Ok(())
    }

    /// Construct and open one provider. A failed OPEN closes it again.
    pub async fn create(
        &self,
        request: ProviderCreateRequest,
    ) -> anyhow::Result<Arc<ProviderProxy>> {
        request.validate(&self.metadata)?;
        let owner = self.construct(&request)?;
        let proxy = Arc::new(ProviderProxy {
            owner,
            permits: Arc::new(tokio::sync::Semaphore::new(
                self.metadata.max_concurrency() as usize
            )),
            metadata: self.metadata.clone(),
            scope: request.scope,
            closing: AtomicBool::new(false),
            closed: tokio::sync::Mutex::new(false),
        });
        if let Err(failure) = proxy.operation(operation::OPEN, &[]).await {
            if let Err(error) = proxy.close().await {
                log::debug!(
                    target: LOG_TARGET,
                    "closing a provider that failed to open: {}",
                    drasi_contracts::ErrorChain(&error)
                );
            }
            return Err(open_failure(&proxy.metadata, failure));
        }
        Ok(proxy)
    }
}

impl ProviderFactoryProxy {
    /// The configuration-only constructor: no I/O.
    fn construct(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<ProviderOwner>> {
        let bytes = drasi_plugin_sdk::__host::providers::encode_create_request(request)?;
        let mut handle = ProviderHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(self.table.create.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.plugin.state(),
                self.index,
                abi::BorrowedBytes::new(&bytes),
                &mut handle,
            ))?
        };
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let vtable = *unsafe { checked_table(handle.vtable)? };
        // An incomplete table cannot be released safely; it stays pinned.
        anyhow::ensure!(
            !handle.state.is_null() && vtable.release.is_some() && vtable.begin.is_some(),
            "incomplete provider table"
        );
        Ok(Arc::new(ProviderOwner {
            handle,
            vtable,
            _plugin: self.plugin.clone(),
        }))
    }
}

fn open_failure(metadata: &ProviderFactoryMetadata, failure: Failure) -> anyhow::Error {
    log::debug!(
        target: LOG_TARGET,
        "provider {} failed to open: {}",
        metadata.implementation.name,
        failure.message
    );
    classify(
        anyhow::anyhow!(
            "provider {} could not be opened: {}",
            metadata.implementation.name,
            failure_reason(&failure)
        ),
        retryable(&failure),
    )
}

/// A short, value-free description of a provider failure.
pub(crate) fn failure_reason(failure: &Failure) -> String {
    match failure.code {
        abi::status::CLOSED => "closed".into(),
        abi::status::BUSY => "busy".into(),
        abi::status::PANICKED => "provider panicked".into(),
        abi::status::CANCELLED => "cancelled".into(),
        _ => ProviderError::from_failure(failure)
            .map(|error| error.reason.to_string())
            .unwrap_or_else(|| "failed".into()),
    }
}

pub(crate) fn retryable(failure: &Failure) -> bool {
    failure.code == abi::status::BUSY
        || failure.retryable
        || ProviderError::from_failure(failure)
            .is_some_and(|error| error.reason == ProviderErrorReason::Unavailable)
}

/// Mark an error terminal or retryable for graph resource construction.
pub(crate) fn classify(error: anyhow::Error, retryable: bool) -> anyhow::Error {
    use drasi_contracts::component::lifecycle::LifecycleError;
    if retryable {
        LifecycleError::retryable(error).into()
    } else {
        LifecycleError::terminal(error).into()
    }
}

struct ProviderOwner {
    handle: ProviderHandle,
    vtable: ProviderVtable,
    _plugin: Arc<PluginOwner>,
}
// SAFETY: Provider operations may begin concurrently from any thread.
unsafe impl Send for ProviderOwner {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ProviderOwner {}

impl ProviderOwner {
    fn begin(&self, code: u32, payload: &[u8]) -> Result<OperationFuture, Failure> {
        let mut operation = abi::OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status(self.vtable.begin.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.handle.state,
                code,
                abi::BorrowedBytes::new(payload),
                &mut operation,
            ))?;
            OperationFuture::new(operation)
        }
    }
}

impl Drop for ProviderOwner {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { self.vtable.release.expect("validated")(self.handle.state) };
    }
}

/// One constructed provider. Requests are bounded by its role, limited
/// to the factory's declared concurrency (BUSY beyond it) and have a
/// deadline. `close` runs CLOSE once; dropping an unclosed provider closes it
/// on the current runtime when there is one.
pub struct ProviderProxy {
    owner: Arc<ProviderOwner>,
    permits: Arc<tokio::sync::Semaphore>,
    metadata: ProviderFactoryMetadata,
    scope: ProviderScope,
    closing: AtomicBool,
    closed: tokio::sync::Mutex<bool>,
}

impl std::fmt::Debug for ProviderProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderProxy")
            .field("implementation", &self.metadata.implementation)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl ProviderProxy {
    pub fn metadata(&self) -> &ProviderFactoryMetadata {
        &self.metadata
    }
    pub fn role(&self) -> ResourceRole {
        self.metadata.role
    }
    pub fn scope(&self) -> &ProviderScope {
        &self.scope
    }

    async fn operation(&self, code: u32, payload: &[u8]) -> Result<ReceivedBytes, Failure> {
        let future = self.owner.begin(code, payload)?;
        tokio::time::timeout(PROVIDER_DEADLINE, future)
            .await
            .unwrap_or_else(|_| {
                Err(
                    ProviderError::unavailable("provider operation deadline elapsed")
                        .into_failure(),
                )
            })
    }

    /// One REQUEST of the role's protocol, which bounds the payload and
    /// reply.
    pub async fn request(&self, payload: &[u8]) -> Result<ReceivedBytes, Failure> {
        let (request_limit, reply_limit) = match self.metadata.role {
            ResourceRole::SecretStore => (
                abi::secret_store::MAX_REQUEST_BYTES,
                abi::secret_store::MAX_REPLY_BYTES,
            ),
            ResourceRole::IdentityProvider => (
                abi::identity::MAX_REQUEST_BYTES,
                abi::identity::MAX_CREDENTIAL_PAYLOAD_BYTES,
            ),
            ResourceRole::StateStore => {
                return Err(Failure::protocol("state stores have no requests"))
            }
        };
        if payload.len() > request_limit {
            return Err(Failure::new(
                abi::status::INVALID_ARGUMENT,
                "provider request exceeds its bound",
            ));
        }
        if self.closing.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        let _permit = self
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::new(abi::status::BUSY, "provider request limit reached"))?;
        let reply = self.operation(operation::REQUEST, payload).await?;
        if reply.len() > reply_limit {
            return Err(Failure::protocol("provider reply exceeds its bound"));
        }
        Ok(reply)
    }

    /// Run CLOSE once, after in-flight requests finish.
    pub async fn close(&self) -> anyhow::Result<()> {
        self.closing.store(true, Ordering::Release);
        let mut closed = self.closed.lock().await;
        if *closed {
            return Ok(());
        }
        let _all = self
            .permits
            .acquire_many(self.metadata.max_concurrency())
            .await;
        *closed = true;
        self.operation(operation::CLOSE, &[])
            .await
            .map_err(|failure| {
                log::debug!(target: LOG_TARGET, "provider close failed: {}", failure.message);
                anyhow::anyhow!(
                    "provider {} did not close cleanly: {}",
                    self.metadata.implementation.name,
                    failure_reason(&failure)
                )
            })?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl ResourceCleanup for ProviderProxy {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.close().await
    }
}

impl Drop for ProviderProxy {
    fn drop(&mut self) {
        if *self.closed.get_mut() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let owner = self.owner.clone();
        let name = self.metadata.implementation.name.clone();
        // The library remains pinned; CLOSE completes before the owner releases.
        // Deliberately detached: Drop cannot wait, and this only runs when the
        // provider was not closed with `close`, which owners call to wait. The
        // task is bounded by PROVIDER_DEADLINE.
        runtime.spawn(async move {
            let closed = match owner.begin(operation::CLOSE, &[]) {
                Ok(future) => tokio::time::timeout(PROVIDER_DEADLINE, future)
                    .await
                    .map(|result| result.map(|_| ()))
                    .unwrap_or_else(|_| Err(Failure::cancelled())),
                Err(failure) => Err(failure),
            };
            if let Err(failure) = closed {
                log::debug!(target: LOG_TARGET, "provider {name} close on drop failed: {}", failure.message);
            }
            drop(owner);
        });
    }
}

/// A statically linked state store factory.
pub struct StateStoreEntry {
    metadata: ProviderFactoryMetadata,
    factory: Arc<dyn StateStoreFactory>,
}

impl StateStoreEntry {
    pub(crate) fn new(
        metadata: ProviderFactoryMetadata,
        factory: Arc<dyn StateStoreFactory>,
    ) -> Self {
        Self { metadata, factory }
    }
    pub fn metadata(&self) -> &ProviderFactoryMetadata {
        &self.metadata
    }
    pub fn validate(&self, request: &StateStoreRequest) -> anyhow::Result<()> {
        request.request.validate(&self.metadata)?;
        self.factory.validate(request)
    }
    /// What a store of `configuration` provides beyond its kind's
    /// `provides`: the factory's pure declaration.
    pub fn declare(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<Vec<drasi_lib::graph::Claim>> {
        self.factory.declare(configuration)
    }
    pub async fn create(
        &self,
        request: &StateStoreRequest,
    ) -> anyhow::Result<Arc<dyn drasi_core::graph::StateStore>> {
        self.validate(request)?;
        self.factory.create(request).await
    }
}

/// One registered provider factory.
#[derive(Clone)]
pub enum ProviderEntry {
    /// A secret store or identity provider reached through the providers
    /// extension (statically linked or loaded).
    Plugin(Arc<ProviderFactoryProxy>),
    /// An in-process state store.
    StateStore(Arc<StateStoreEntry>),
}

impl ProviderEntry {
    pub fn metadata(&self) -> &ProviderFactoryMetadata {
        match self {
            Self::Plugin(factory) => factory.metadata(),
            Self::StateStore(factory) => factory.metadata(),
        }
    }

    /// Pure validation of a creation request, including the plugin's own.
    pub fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        match self {
            Self::Plugin(factory) => factory.validate(request),
            Self::StateStore(factory) => factory.validate(&StateStoreRequest {
                request: request.clone(),
                storage_root: None,
            }),
        }
    }
}

/// Provider factories of every registered plugin, keyed by implementation.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    entries: BTreeMap<ImplementationIdentity, ProviderEntry>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register every entry or none.
    pub fn register(
        &mut self,
        entries: impl IntoIterator<Item = ProviderEntry>,
    ) -> anyhow::Result<()> {
        let mut next = self.entries.clone();
        for entry in entries {
            let identity = entry.metadata().implementation.clone();
            anyhow::ensure!(
                !next.keys().any(|existing| existing.name == identity.name
                    && existing.version == identity.version),
                "provider {}@{} is already registered",
                identity.name,
                identity.version
            );
            next.insert(identity, entry);
        }
        self.entries = next;
        Ok(())
    }

    /// The unambiguous factory of `kind` in `role`, optionally of one
    /// implementation version.
    pub fn get(
        &self,
        role: ResourceRole,
        kind: &str,
        version: Option<&str>,
    ) -> anyhow::Result<&ProviderEntry> {
        let entry = self.lookup(kind, version)?;
        anyhow::ensure!(
            entry.metadata().role == role,
            "kind {kind} is a {}, not a {}",
            entry.metadata().role.words(),
            role.words()
        );
        Ok(entry)
    }

    /// The unambiguous factory of `kind` in any resource role.
    pub fn lookup(&self, kind: &str, version: Option<&str>) -> anyhow::Result<&ProviderEntry> {
        let mut matches = self.entries.iter().filter(|(identity, _)| {
            identity.name.as_ref() == kind
                && version.is_none_or(|version| identity.version.as_ref() == version)
        });
        let (_, entry) = matches.next().ok_or_else(|| {
            anyhow::anyhow!(
                "no provider {kind}{} is registered",
                version
                    .map(|version| format!("@{version}"))
                    .unwrap_or_default()
            )
        })?;
        anyhow::ensure!(
            matches.next().is_none(),
            "provider {kind} has several registered versions; name one"
        );
        Ok(entry)
    }

    pub fn metadata(&self) -> Vec<ProviderFactoryMetadata> {
        self.entries
            .values()
            .map(|entry| entry.metadata().clone())
            .collect()
    }

    pub fn entries(&self) -> impl Iterator<Item = &ProviderEntry> {
        self.entries.values()
    }

    /// The registered factories as DrasiLib's provider registry, which a
    /// definition's compiler reads (`DrasiLibBuilder::with_provider_registry`).
    /// Register further factories in the returned registry, or with
    /// [`Self::register_into`], to make them visible to the next compile.
    pub fn definition_registry(&self) -> anyhow::Result<drasi_lib::definition::ProviderRegistry> {
        let registry = drasi_lib::definition::ProviderRegistry::new();
        self.register_into(&registry)?;
        Ok(registry)
    }

    /// Registers every factory in DrasiLib's provider `registry`.
    pub fn register_into(
        &self,
        registry: &drasi_lib::definition::ProviderRegistry,
    ) -> anyhow::Result<()> {
        for entry in self.entries.values() {
            let metadata = entry.metadata();
            registry.register(drasi_lib::definition::ProviderDescriptor {
                role: metadata.role,
                implementation: metadata.implementation.clone(),
                configuration_version: metadata.configuration_version,
                configuration: crate::plugins::runtime_configuration_schema(
                    &metadata.configuration,
                ),
                json_schema: Some(crate::plugins::config::json_schema(
                    &metadata.configuration,
                    Some(&metadata.details),
                )),
                kind_capabilities: metadata.kind_capabilities.clone(),
                declare: match entry {
                    ProviderEntry::StateStore(factory) => {
                        let factory = factory.clone();
                        Some(drasi_lib::definition::ProviderDeclare::new(
                            move |configuration| factory.declare(configuration),
                        ))
                    }
                    ProviderEntry::Plugin(_) => None,
                },
                validate: Some({
                    let entry = entry.clone();
                    let implementation = metadata.implementation.clone();
                    let configuration_version = metadata.configuration_version;
                    // The plugin's own rules, refused at the setting they name
                    // (`ConfigurationRefusal`, carried typed across the ABI).
                    drasi_lib::definition::ProviderValidate::new(move |configuration| {
                        entry.validate(&ProviderCreateRequest {
                            implementation: implementation.clone(),
                            configuration_version,
                            configuration: configuration.clone(),
                            scope: ProviderScope {
                                instance: "validation".into(),
                                graph: None,
                                resource: "provider".into(),
                            },
                        })
                    })
                }),
            })?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn secret_reference(key: &str) -> anyhow::Result<(bool, &str)> {
    let (kind, name) = key
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("expected secret:NAME or secret-json:NAME"))?;
    let json = match kind {
        "secret" => false,
        "secret-json" => true,
        _ => anyhow::bail!("a secret store resolves only secret:NAME and secret-json:NAME"),
    };
    drasi_plugin_sdk::__host::secret_store::validate_name(name)?;
    Ok((json, name))
}

/// A secret store bound as a configuration resolver: `secret:NAME` resolves
/// to a string and `secret-json:NAME` to parsed JSON. Each resolution is one
/// provider request; the Host caches nothing.
pub struct SecretStoreResolver {
    provider: Arc<ProviderProxy>,
    resource: String,
}

impl SecretStoreResolver {
    pub fn new(provider: Arc<ProviderProxy>, resource: impl Into<String>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            provider.role() == ResourceRole::SecretStore,
            "a secret-store resource requires a secret-store provider"
        );
        Ok(Self {
            provider,
            resource: resource.into(),
        })
    }
    pub fn provider(&self) -> &Arc<ProviderProxy> {
        &self.provider
    }
}

#[async_trait::async_trait]
impl ConfigurationResolver for SecretStoreResolver {
    fn validate_reference(&self, key: &str) -> anyhow::Result<()> {
        secret_reference(key).map(|_| ())
    }

    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
        let (json, name) = secret_reference(key)?;
        let payload = drasi_plugin_sdk::__host::secret_store::encode_request(name)?;
        let reply = self.provider.request(&payload).await.map_err(|failure| {
            log::debug!(
                target: LOG_TARGET,
                "secret store {} could not resolve {name}: {}",
                self.resource,
                failure.message
            );
            classify(
                anyhow::anyhow!(
                    "secret store {} could not resolve {name}: {}",
                    self.resource,
                    failure_reason(&failure)
                ),
                retryable(&failure),
            )
        })?;
        let value = drasi_plugin_sdk::__host::secret_store::decode_reply(&reply)?.into_inner();
        if json {
            serde_json::from_str(&value).map_err(|_| {
                classify(
                    anyhow::anyhow!(
                        "secret {name} of secret store {} is not valid JSON",
                        self.resource
                    ),
                    false,
                )
            })
        } else {
            Ok(value.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_provider_tables_are_refused_before_use() {
        unsafe extern "C" fn factories(_: *mut std::ffi::c_void) -> abi::Reply {
            abi::Reply::empty()
        }
        unsafe extern "C" fn validate(
            _: *mut std::ffi::c_void,
            _: u32,
            _: abi::BorrowedBytes,
        ) -> abi::Status {
            abi::Status::ok()
        }
        unsafe extern "C" fn create(
            _: *mut std::ffi::c_void,
            _: u32,
            _: abi::BorrowedBytes,
            _: *mut ProviderHandle,
        ) -> abi::Status {
            abi::Status::ok()
        }
        let valid = PluginProviders {
            header: abi::Header::new::<PluginProviders>(),
            factories: Some(factories),
            validate: Some(validate),
            create: Some(create),
        };
        assert!(
            unsafe { crate::plugins::library::read_extension::<PluginProviders>(None) }.is_err()
        );
        assert!(unsafe { crate::plugins::library::read_extension(Some(&valid)) }.is_ok());
        for fault in 0..4 {
            let mut invalid = valid;
            match fault {
                0 => invalid.header.size -= 8,
                1 => invalid.header.minor += 1,
                2 => invalid.validate = None,
                _ => invalid.create = None,
            }
            assert!(
                unsafe { crate::plugins::library::read_extension(Some(&invalid)) }.is_err(),
                "{fault}"
            );
        }
    }

    #[test]
    fn resource_roles_map_to_purposes() {
        for role in [
            ResourceRole::SecretStore,
            ResourceRole::IdentityProvider,
            ResourceRole::StateStore,
        ] {
            assert_eq!(purpose_role(role_purpose(role)), Some(role));
        }
        assert_eq!(purpose_role(ResourcePurpose::Checkpoint), None);
    }
}
