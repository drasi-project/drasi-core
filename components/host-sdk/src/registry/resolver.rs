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

//! Version resolver for finding compatible plugin versions from an OCI registry.

use crate::loader::supported_plugin_abi;
use crate::registry::oci::OciRegistryClient;
use crate::registry::platform::{
    fallback_arch_suffixes, target_triple_to_arch_suffix, target_triple_to_oci_platform,
};
use crate::registry::types::{annotations, HostVersionInfo, PluginReference, ResolvedPlugin};
use anyhow::{bail, Context, Result};
use log::{debug, info, warn};
use semver::Version;
use std::collections::BTreeMap;

/// Resolves plugin references to specific compatible versions.
///
/// Compatibility is decided only from the artifact's declared manifest
/// annotations, before anything is downloaded: every artifact must declare its
/// plugin ABI version, which is checked with the same rule the binary loader
/// applies. Package versions never stand in for an ABI.
pub struct PluginResolver<'a> {
    client: &'a OciRegistryClient,
    host_info: &'a HostVersionInfo,
}

impl<'a> PluginResolver<'a> {
    /// Create a new resolver.
    pub fn new(client: &'a OciRegistryClient, host_info: &'a HostVersionInfo) -> Self {
        Self { client, host_info }
    }

    /// Resolve a plugin reference to a specific compatible version.
    ///
    /// - If a tag is specified, validates compatibility and returns it.
    /// - If no tag, finds the latest version compatible with the host's plugin ABI.
    pub async fn resolve(
        &self,
        reference: &str,
        default_registry: &str,
    ) -> Result<ResolvedPlugin, crate::HostError> {
        let result: anyhow::Result<ResolvedPlugin> = async move {
            let parsed = PluginReference::parse(reference, default_registry)?;

            match &parsed.tag {
                Some(tag) => self.resolve_exact(&parsed, tag).await,
                None => self.resolve_latest_compatible(&parsed).await,
            }
        }
        .await;
        result.map_err(crate::HostError::registry)
    }

    /// Resolve an exact version tag — append platform suffix and validate compatibility.
    async fn resolve_exact(&self, parsed: &PluginReference, tag: &str) -> Result<ResolvedPlugin> {
        let arch_suffix = target_triple_to_arch_suffix(&self.host_info.target_triple)
            .context("unsupported platform — cannot determine architecture suffix")?;

        // Build list of suffixes to try: primary first, then fallbacks
        let mut suffixes = vec![arch_suffix];
        suffixes.extend(fallback_arch_suffixes(&self.host_info.target_triple));

        let mut last_err = None;
        for suffix in &suffixes {
            let platform_tag = format!("{tag}-{suffix}");
            let full_ref = format!("{}/{}:{}", parsed.registry, parsed.repository, platform_tag);

            debug!("Resolving exact version: {tag} (platform tag: {platform_tag})");

            match self
                .client
                .fetch_manifest_annotations_with_digest(&full_ref)
                .await
            {
                Ok((annotations, digest)) => {
                    self.check_compatibility(&annotations, &full_ref)?;
                    return self.resolved(parsed, tag, &annotations, digest);
                }
                Err(e) => {
                    if suffixes.len() > 1 {
                        debug!("Tag {platform_tag} not found, trying next suffix...");
                    }
                    last_err = Some(e);
                }
            }
        }

        Err(last_err
            .unwrap_or_else(|| anyhow::anyhow!("no matching platform tag found"))
            .context("failed to fetch manifest annotations"))
    }

    /// Resolve the latest compatible version by listing tags and checking each.
    async fn resolve_latest_compatible(&self, parsed: &PluginReference) -> Result<ResolvedPlugin> {
        let base_ref = format!("{}/{}", parsed.registry, parsed.repository);

        info!("Resolving latest compatible version for {base_ref}...");

        let arch_suffix = target_triple_to_arch_suffix(&self.host_info.target_triple)
            .context("unsupported platform — cannot determine architecture suffix")?;

        // Build list of suffixes to try: primary first, then fallbacks
        let mut suffixes = vec![arch_suffix.clone()];
        suffixes.extend(fallback_arch_suffixes(&self.host_info.target_triple));

        // List all tags
        let ref_for_tags = parsed.to_oci_reference();
        let tags = self
            .client
            .list_tags(&ref_for_tags)
            .await
            .context("failed to list tags")?;

        if tags.is_empty() {
            bail!("no tags found for {base_ref}");
        }

        // Try each suffix in order
        for suffix in &suffixes {
            let expected_suffix = format!("-{suffix}");
            let mut semver_tags: Vec<(Version, String)> = tags
                .iter()
                .filter_map(|tag| {
                    let version_str = tag.strip_suffix(&expected_suffix)?;
                    Version::parse(version_str).ok().and_then(|v| {
                        if v.pre.is_empty() {
                            Some((v, version_str.to_string()))
                        } else {
                            debug!("  Skipping pre-release tag: {version_str}");
                            None
                        }
                    })
                })
                .collect();

            semver_tags.sort_by(|a, b| b.0.cmp(&a.0)); // newest first

            if semver_tags.is_empty() {
                if suffixes.len() > 1 {
                    debug!("No tags found for suffix {suffix}, trying next...");
                }
                continue;
            }

            debug!(
                "Found {} semver tags for {}, checking compatibility (newest first)...",
                semver_tags.len(),
                suffix
            );

            // Check each tag for compatibility
            for (_version, version_str) in &semver_tags {
                let platform_tag = format!("{version_str}-{suffix}");
                let full_ref = format!("{base_ref}:{platform_tag}");

                // The digest returned with the checked annotations is the one
                // resolved: a tag moved after the check cannot substitute
                // another manifest.
                match self
                    .client
                    .fetch_manifest_annotations_with_digest(&full_ref)
                    .await
                {
                    Ok((ann, digest)) => {
                        let mismatches = self.compatibility_mismatches(&ann);
                        if mismatches.is_empty() {
                            info!("Found compatible version: {version_str} ({full_ref})");
                            return self.resolved(parsed, version_str, &ann, digest);
                        }
                        debug!("  {version_str} — incompatible:\n{}", mismatches.join("\n"));
                    }
                    Err(e) => {
                        warn!("Failed to check {full_ref}: {e}");
                    }
                }
            }
        }

        bail!(
            "no compatible version found for {} on platform {}\n  Host plugin ABI: {}\n  Checked tags across {} platform suffix(es). Every candidate must declare its ABI version; artifacts without it must be republished with validated metadata.",
            base_ref,
            arch_suffix,
            self.host_info.abi_version(),
            suffixes.len()
        )
    }

    fn resolved(
        &self,
        parsed: &PluginReference,
        version: &str,
        ann: &BTreeMap<String, String>,
        digest: String,
    ) -> Result<ResolvedPlugin> {
        let declared = |key: &str| -> Result<String> {
            ann.get(key)
                .cloned()
                .with_context(|| format!("missing validated annotation {key}"))
        };
        Ok(ResolvedPlugin {
            reference: format!("{}/{}@{}", parsed.registry, parsed.repository, digest),
            version: version.to_string(),
            sdk_version: ann
                .get(annotations::SDK_VERSION)
                .cloned()
                .unwrap_or_default(),
            abi_version: declared(annotations::ABI_VERSION)?,
            core_version: ann
                .get(annotations::CORE_VERSION)
                .cloned()
                .unwrap_or_default(),
            lib_version: ann
                .get(annotations::LIB_VERSION)
                .cloned()
                .unwrap_or_default(),
            platform: target_triple_to_oci_platform(&self.host_info.target_triple)
                .map(|p| p.to_string())
                .unwrap_or_default(),
            filename: self.derive_filename(ann)?,
            digest,
        })
    }

    /// Check if a plugin's annotations indicate compatibility with the host.
    #[cfg(test)]
    fn is_compatible(&self, ann: &BTreeMap<String, String>) -> bool {
        self.compatibility_mismatches(ann).is_empty()
    }

    /// Validate compatibility and return an error with details if incompatible.
    fn check_compatibility(&self, ann: &BTreeMap<String, String>, reference: &str) -> Result<()> {
        let mismatches = self.compatibility_mismatches(ann);
        if mismatches.is_empty() {
            return Ok(());
        }
        let declared = |key: &str| ann.get(key).map(String::as_str).unwrap_or("<missing>");
        bail!(
            "plugin {reference} is incompatible with this host:\n  plugin ABI: host={}, plugin={}\n{}",
            self.host_info.abi_version(),
            declared(annotations::ABI_VERSION),
            mismatches.join("\n")
        )
    }

    fn compatibility_mismatches(&self, ann: &BTreeMap<String, String>) -> Vec<String> {
        let mut mismatches = Vec::new();
        match ann.get(annotations::ABI_VERSION) {
            Some(version) if supported_plugin_abi(version) => {}
            Some(version) => mismatches.push(format!(
                "  unsupported plugin ABI version: host={}, plugin={version} (requires the same major and minor before 1.0, then the same major and an older or equal minor)",
                self.host_info.abi_version()
            )),
            None => mismatches.push(format!(
                "  plugin ABI version: missing annotation ({})",
                annotations::ABI_VERSION
            )),
        }
        let host_target = &self.host_info.target_triple;
        match ann.get(annotations::TARGET_TRIPLE) {
            Some(target) if target == host_target => {}
            Some(target) => {
                mismatches.push(format!("  target: host={host_target}, plugin={target}"))
            }
            None => mismatches.push(format!(
                "  target: missing annotation ({})",
                annotations::TARGET_TRIPLE
            )),
        }
        mismatches
    }

    /// The binary filename the artifact declares.
    fn derive_filename(&self, ann: &BTreeMap<String, String>) -> Result<String> {
        plugin_filename(ann)
    }
}

fn plugin_filename(annotations: &BTreeMap<String, String>) -> Result<String> {
    let filename = annotations
        .get(annotations::FILENAME)
        .context("plugin artifact omitted its filename")?;
    let mut components = std::path::Path::new(filename).components();
    anyhow::ensure!(
        matches!(components.next(), Some(std::path::Component::Normal(_)))
            && components.next().is_none()
            && !filename.contains(['\\', '\0', ':']),
        "plugin artifact filename must be a single file name",
    );
    Ok(filename.clone())
}

#[cfg(test)]
mod tests;
