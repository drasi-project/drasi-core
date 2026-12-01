// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! OCI registry support for plugin distribution.
//!
//! This module provides:
//! - Types for plugin metadata, version info, and registry configuration
//! - Platform mapping between OCI platform strings and Rust target triples
//! - OCI client for interacting with container registries
//! - Version resolver for finding compatible plugin versions

pub mod cosign;
pub mod local_dir;
pub mod oci;
pub mod platform;
pub mod resolver;
pub mod types;

/// An OCI client.
///
/// oci-client builds its reqwest client internally and cannot take a rustls
/// provider or configuration, and reqwest is built with `rustls-no-provider`,
/// so the client uses the process-default provider. The Host SDK never
/// installs one: the application installs it before using the registry (for
/// example `rustls::crypto::ring::default_provider().install_default()`).
/// Without one this refuses, rather than letting reqwest panic.
pub(crate) fn oci_client(
    config: oci_client::client::ClientConfig,
) -> anyhow::Result<oci_client::Client> {
    anyhow::ensure!(
        rustls::crypto::CryptoProvider::get_default().is_some(),
        "the OCI registry client needs a process-default rustls CryptoProvider; install one \
         before using the registry, for example \
         rustls::crypto::ring::default_provider().install_default()"
    );
    Ok(oci_client::Client::try_from(config)?)
}

#[cfg(test)]
pub(crate) fn install_test_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub use cosign::{
    matches_trusted_identity, CosignVerifier, SignatureStatus, TrustedIdentity, VerificationConfig,
    VerificationResult,
};
pub use local_dir::{LocalDirRegistry, LocalPluginInfo};
pub use oci::{DownloadResult, OciRegistryClient, PluginSearchResult, PluginVersionInfo};
pub use platform::{
    fallback_arch_suffixes, oci_platform_to_target_triple, strip_arch_suffix,
    target_triple_to_arch_suffix, target_triple_to_oci_platform, OciPlatform,
};
pub use resolver::PluginResolver;
pub use types::{
    HostVersionInfo, PluginMetadataJson, PluginSourceKind, RegistryAuth, RegistryConfig,
    ResolvedPlugin,
};
