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

//! Core types for plugin registry operations.

use serde::{Deserialize, Serialize};

/// Configuration for connecting to an OCI plugin registry.
#[derive(Debug, Clone)]
pub struct RegistryConfig {
    /// Default registry prefix for short plugin names (e.g., "ghcr.io/drasi-project").
    pub default_registry: String,
    /// Authentication credentials.
    pub auth: RegistryAuth,
}

/// Authentication for an OCI registry.
#[derive(Debug, Clone)]
pub enum RegistryAuth {
    /// No authentication (public registries).
    Anonymous,
    /// Username/password or token-based authentication.
    Basic { username: String, password: String },
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            default_registry: "ghcr.io/drasi-project".to_string(),
            auth: RegistryAuth::Anonymous,
        }
    }
}

/// Version information from the host application, used for compatibility checks.
///
/// All version fields use semver format. Ordinary Source/Reaction artifacts
/// require a major.minor match for the SDK, core and lib package versions *and*
/// the declared FFI ABI. The host's ABIs are not fields: they always come from
/// the SDKs the binary loader uses ([`Self::abi_version`],
/// [`Self::computation_abi_version`]), never from a Cargo package version.
#[derive(Debug, Clone)]
pub struct HostVersionInfo {
    /// The plugin ABI families the host loads ([`crate::abi_families`]).
    pub families: Vec<crate::abi_families::AbiFamily>,
    /// Version of drasi-plugin-sdk used by the host.
    pub sdk_version: String,
    /// Version of drasi-core used by the host.
    pub core_version: String,
    /// Version of drasi-lib used by the host.
    pub lib_version: String,
    /// Host's Rust target triple (e.g., "x86_64-unknown-linux-gnu").
    pub target_triple: String,
}

impl HostVersionInfo {
    /// Version information with every ABI family this host loads.
    pub fn new(
        sdk_version: impl Into<String>,
        core_version: impl Into<String>,
        lib_version: impl Into<String>,
        target_triple: impl Into<String>,
    ) -> Self {
        Self {
            families: crate::abi_families::host_families(),
            sdk_version: sdk_version.into(),
            core_version: core_version.into(),
            lib_version: lib_version.into(),
            target_triple: target_triple.into(),
        }
    }

    pub fn family(&self, name: &str) -> Option<&crate::abi_families::AbiFamily> {
        crate::abi_families::find(&self.families, name)
    }

    /// The ordinary FFI ABI of the host's descriptor loader, or `none` when
    /// that family is not loaded. Independent of the SDK package version.
    pub fn abi_version(&self) -> &'static str {
        self.family(crate::loader::ORDINARY_ABI_FAMILY)
            .map_or("none", |family| family.abi_version)
    }

    /// The native ComputationGraph ABI used by the host's native loader.
    pub fn computation_abi_version(&self) -> &'static str {
        self.family(crate::abi_families::COMPUTATION_ABI_FAMILY)
            .map_or("none", |family| family.abi_version)
    }
}

/// A fully resolved plugin reference, ready to download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedPlugin {
    /// Full OCI reference with digest (e.g., "ghcr.io/drasi-project/source/postgres@sha256:abc123").
    pub reference: String,
    /// Plugin version (e.g., "0.1.8").
    pub version: String,
    /// SDK Cargo package version of the plugin.
    pub sdk_version: String,
    /// Declared ABI family (`ordinary` or `computation`), validated during resolution.
    pub abi_family: String,
    /// Declared ABI version of that family, validated during resolution.
    pub abi_version: String,
    /// Core version of the plugin.
    pub core_version: String,
    /// Lib version of the plugin.
    pub lib_version: String,
    /// OCI platform string (e.g., "linux/amd64").
    pub platform: String,
    /// SHA256 digest of the manifest.
    pub digest: String,
    /// Expected filename for the downloaded binary.
    pub filename: String,
}

/// Plugin metadata as stored in the OCI metadata layer (metadata.json).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMetadataJson {
    /// Crate name (e.g., "drasi-source-postgres").
    pub name: String,
    /// Plugin kind (e.g., "postgres").
    pub kind: String,
    /// Plugin type: "source", "reaction", or "bootstrap".
    #[serde(rename = "type")]
    pub plugin_type: String,
    /// Plugin version (e.g., "0.1.8").
    pub version: String,
    /// SDK Cargo package version.
    pub sdk_version: String,
    /// Declared ABI family. Metadata without it can be inspected, but an absent
    /// family or ABI version never establishes compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi_family: Option<String>,
    /// ABI version of that family, read from the binary's marker at build time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// drasi-core version.
    pub core_version: String,
    /// drasi-lib version.
    pub lib_version: String,
    /// Rust target triple.
    pub target_triple: String,
    /// Optional description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional license.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

/// A parsed plugin reference, broken into components.
#[derive(Debug, Clone)]
pub struct PluginReference {
    /// Full registry host (e.g., "ghcr.io").
    pub registry: String,
    /// Repository path (e.g., "drasi/source/postgres").
    pub repository: String,
    /// Tag or digest (e.g., "0.1.8" or "sha256:abc123").
    pub tag: Option<String>,
}

impl PluginReference {
    /// Parse a plugin reference string.
    ///
    /// Supports:
    /// - Full: `ghcr.io/drasi-project/source/postgres:0.1.8`
    /// - Short: `source/postgres:0.1.8` (uses default registry)
    /// - No tag: `source/postgres` (latest compatible)
    pub fn parse(reference: &str, default_registry: &str) -> anyhow::Result<Self> {
        let (ref_without_tag, tag) = if let Some(at_pos) = reference.rfind('@') {
            (
                &reference[..at_pos],
                Some(reference[at_pos + 1..].to_string()),
            )
        } else if let Some(colon_pos) = reference.rfind(':') {
            // Only treat as tag if the colon is after the last slash
            let last_slash = reference.rfind('/').unwrap_or(0);
            if colon_pos > last_slash {
                (
                    &reference[..colon_pos],
                    Some(reference[colon_pos + 1..].to_string()),
                )
            } else {
                (reference, None)
            }
        } else {
            (reference, None)
        };

        // Check if reference contains a registry (has a dot in the first path segment)
        let parts: Vec<&str> = ref_without_tag.splitn(2, '/').collect();
        let (registry, repository) = if parts.len() == 2 && parts[0].contains('.') {
            // Full reference: ghcr.io/drasi-project/source/postgres
            // Registry is first segment with dot, repository is the rest
            let first_slash = ref_without_tag
                .find('/')
                .expect("registry reference must contain '/'");
            let registry = &ref_without_tag[..first_slash];
            let repository = &ref_without_tag[first_slash + 1..];
            (registry.to_string(), repository.to_string())
        } else {
            // Short reference: source/postgres or drasi/source/postgres
            // Expand with default registry
            let (reg, ns) = if let Some(slash) = default_registry.find('/') {
                (
                    default_registry[..slash].to_string(),
                    default_registry[slash + 1..].to_string(),
                )
            } else {
                (default_registry.to_string(), String::new())
            };

            let repo = if ns.is_empty() {
                ref_without_tag.to_string()
            } else {
                format!("{ns}/{ref_without_tag}")
            };

            (reg, repo)
        };

        Ok(Self {
            registry,
            repository,
            tag,
        })
    }

    /// Convert to an OCI reference string.
    pub fn to_oci_reference(&self) -> String {
        match &self.tag {
            Some(tag) => format!("{}/{}:{}", self.registry, self.repository, tag),
            None => format!("{}/{}", self.registry, self.repository),
        }
    }
}

/// Determines whether a plugin source string refers to an OCI registry or a local directory.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginSourceKind {
    /// OCI registry URL (e.g., "ghcr.io/drasi-project").
    Oci(String),
    /// Local filesystem directory containing plugin binaries.
    LocalDir(std::path::PathBuf),
}

impl PluginSourceKind {
    /// Parse a registry/source string into the appropriate kind.
    ///
    /// Local paths are detected cross-platform:
    /// - Unix absolute: `/opt/plugins`
    /// - Windows drive: `C:\plugins`, `D:/plugins`
    /// - Windows UNC: `\\server\share\plugins`
    /// - Relative: `./plugins`, `../plugins`, `.\plugins`, `..\plugins`
    /// - Home-relative: `~/plugins`
    /// - file:// URI: `file:///opt/plugins`
    ///
    /// Everything else is treated as an OCI registry URL.
    pub fn parse(value: &str) -> Self {
        if value.starts_with("file://") {
            return Self::LocalDir(std::path::PathBuf::from(
                value.strip_prefix("file://").unwrap_or(value),
            ));
        }
        if value.starts_with('/') {
            return Self::LocalDir(std::path::PathBuf::from(value));
        }
        if value.starts_with("./")
            || value.starts_with("../")
            || value.starts_with(".\\")
            || value.starts_with("..\\")
        {
            return Self::LocalDir(std::path::PathBuf::from(value));
        }
        if value.starts_with('~') {
            return Self::LocalDir(std::path::PathBuf::from(value));
        }
        // Windows drive letter: C:\ or C:/
        if value.len() >= 3 {
            let bytes = value.as_bytes();
            if bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                return Self::LocalDir(std::path::PathBuf::from(value));
            }
        }
        // Windows UNC: \\server\share
        if value.starts_with("\\\\") {
            return Self::LocalDir(std::path::PathBuf::from(value));
        }
        Self::Oci(value.to_string())
    }

    /// Returns `true` if this is a local directory source.
    pub fn is_local(&self) -> bool {
        matches!(self, Self::LocalDir(_))
    }

    /// Returns `true` if this is an OCI registry source.
    pub fn is_oci(&self) -> bool {
        matches!(self, Self::Oci(_))
    }
}

/// OCI annotation keys used for Drasi plugin metadata.
pub mod annotations {
    pub const PLUGIN_KIND: &str = "io.drasi.plugin.kind";
    pub const PLUGIN_TYPE: &str = "io.drasi.plugin.type";
    pub const SDK_VERSION: &str = "io.drasi.plugin.sdk-version";
    pub const ABI_FAMILY: &str = "io.drasi.plugin.abi-family";
    pub const ABI_VERSION: &str = "io.drasi.plugin.abi-version";
    pub const FILENAME: &str = "io.drasi.plugin.filename";
    pub const CORE_VERSION: &str = "io.drasi.plugin.core-version";
    pub const LIB_VERSION: &str = "io.drasi.plugin.lib-version";
    pub const TARGET_TRIPLE: &str = "io.drasi.plugin.target-triple";
}

/// OCI media types for Drasi plugin artifacts.
pub mod media_types {
    pub const PLUGIN_BINARY: &str = "application/vnd.drasi.plugin.v1+binary";
    pub const PLUGIN_METADATA: &str = "application/vnd.drasi.plugin.v1+metadata";
    pub const PLUGIN_CONFIG: &str = "application/vnd.drasi.plugin.v1+config";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_metadata_is_inspectable_without_inventing_an_abi() {
        let metadata: PluginMetadataJson = serde_json::from_value(serde_json::json!({
            "name": "drasi-source-mock",
            "kind": "mock",
            "type": "source",
            "version": "0.1.0",
            "sdk_version": "0.11.3",
            "core_version": "0.5.10",
            "lib_version": "0.9.3",
            "target_triple": "aarch64-apple-darwin"
        }))
        .expect("inspect legacy metadata");
        assert_eq!(metadata.abi_family, None);
        assert_eq!(metadata.abi_version, None);
        let serialized = serde_json::to_value(&metadata).expect("serialize legacy metadata");
        assert!(serialized.get("abi_family").is_none());
        assert!(serialized.get("abi_version").is_none());
    }

    #[test]
    fn metadata_keeps_package_and_abi_versions_separate() {
        let metadata: PluginMetadataJson = serde_json::from_value(serde_json::json!({
            "name": "drasi-source-mock",
            "kind": "mock",
            "type": "source",
            "version": "0.1.0",
            "sdk_version": "0.11.3",
            "abi_family": "ordinary",
            "abi_version": "0.19.0",
            "core_version": "0.5.10",
            "lib_version": "0.9.3",
            "target_triple": "aarch64-apple-darwin"
        }))
        .expect("new metadata");
        assert_eq!(metadata.sdk_version, "0.11.3");
        assert_eq!(metadata.abi_family.as_deref(), Some("ordinary"));
        assert_eq!(metadata.abi_version.as_deref(), Some("0.19.0"));
        let serialized = serde_json::to_value(&metadata).expect("serialize metadata");
        assert_eq!(serialized["sdk_version"], "0.11.3");
        assert_eq!(serialized["abi_version"], "0.19.0");
    }

    #[test]
    fn test_parse_full_reference() {
        let p = PluginReference::parse(
            "ghcr.io/drasi-project/source/postgres:0.1.8",
            "ghcr.io/drasi-project",
        )
        .unwrap();
        assert_eq!(p.registry, "ghcr.io");
        assert_eq!(p.repository, "drasi-project/source/postgres");
        assert_eq!(p.tag, Some("0.1.8".to_string()));
    }

    #[test]
    fn test_parse_short_reference() {
        let p = PluginReference::parse("source/postgres:0.1.8", "ghcr.io/drasi-project").unwrap();
        assert_eq!(p.registry, "ghcr.io");
        assert_eq!(p.repository, "drasi-project/source/postgres");
        assert_eq!(p.tag, Some("0.1.8".to_string()));
    }

    #[test]
    fn test_parse_no_tag() {
        let p = PluginReference::parse("source/postgres", "ghcr.io/drasi-project").unwrap();
        assert_eq!(p.registry, "ghcr.io");
        assert_eq!(p.repository, "drasi-project/source/postgres");
        assert_eq!(p.tag, None);
    }

    #[test]
    fn test_parse_third_party() {
        let p = PluginReference::parse(
            "ghcr.io/acme-corp/custom-source:1.0.0",
            "ghcr.io/drasi-project",
        )
        .unwrap();
        assert_eq!(p.registry, "ghcr.io");
        assert_eq!(p.repository, "acme-corp/custom-source");
        assert_eq!(p.tag, Some("1.0.0".to_string()));
    }

    #[test]
    fn test_to_oci_reference() {
        let p = PluginReference::parse("source/postgres:0.1.8", "ghcr.io/drasi-project").unwrap();
        assert_eq!(
            p.to_oci_reference(),
            "ghcr.io/drasi-project/source/postgres:0.1.8"
        );
    }

    #[test]
    fn test_to_oci_reference_no_tag() {
        let p = PluginReference::parse("source/postgres", "ghcr.io/drasi-project").unwrap();
        assert_eq!(
            p.to_oci_reference(),
            "ghcr.io/drasi-project/source/postgres"
        );
    }

    // ── PluginSourceKind tests ──

    #[test]
    fn test_source_kind_oci_urls() {
        assert_eq!(
            PluginSourceKind::parse("ghcr.io/drasi-project"),
            PluginSourceKind::Oci("ghcr.io/drasi-project".to_string())
        );
        assert_eq!(
            PluginSourceKind::parse("registry.example.com/plugins"),
            PluginSourceKind::Oci("registry.example.com/plugins".to_string())
        );
        assert!(PluginSourceKind::parse("ghcr.io/drasi-project").is_oci());
        assert!(!PluginSourceKind::parse("ghcr.io/drasi-project").is_local());
    }

    #[test]
    fn test_source_kind_unix_absolute() {
        assert_eq!(
            PluginSourceKind::parse("/opt/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("/opt/plugins"))
        );
        assert_eq!(
            PluginSourceKind::parse("/home/user/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("/home/user/plugins"))
        );
        assert!(PluginSourceKind::parse("/opt/plugins").is_local());
    }

    #[test]
    fn test_source_kind_relative_paths() {
        assert_eq!(
            PluginSourceKind::parse("./plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("./plugins"))
        );
        assert_eq!(
            PluginSourceKind::parse("../drasi-core/target/debug/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from(
                "../drasi-core/target/debug/plugins"
            ))
        );
    }

    #[test]
    fn test_source_kind_windows_relative() {
        assert_eq!(
            PluginSourceKind::parse(".\\plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from(".\\plugins"))
        );
        assert_eq!(
            PluginSourceKind::parse("..\\plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("..\\plugins"))
        );
    }

    #[test]
    fn test_source_kind_home_relative() {
        assert_eq!(
            PluginSourceKind::parse("~/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("~/plugins"))
        );
    }

    #[test]
    fn test_source_kind_file_uri() {
        assert_eq!(
            PluginSourceKind::parse("file:///opt/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("/opt/plugins"))
        );
        assert_eq!(
            PluginSourceKind::parse("file://C:/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("C:/plugins"))
        );
    }

    #[test]
    fn test_source_kind_windows_drive() {
        assert_eq!(
            PluginSourceKind::parse("C:\\plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("C:\\plugins"))
        );
        assert_eq!(
            PluginSourceKind::parse("D:/plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("D:/plugins"))
        );
    }

    #[test]
    fn test_source_kind_windows_unc() {
        assert_eq!(
            PluginSourceKind::parse("\\\\server\\share\\plugins"),
            PluginSourceKind::LocalDir(std::path::PathBuf::from("\\\\server\\share\\plugins"))
        );
    }
}
