// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional, read-only plugin information published through the
//! `drasi_plugin_info` extension: presentation (display name,
//! description, icon) of the plugin and of its factories, and build provenance.
//! It never affects construction, compatibility or graph behaviour; Hosts use it
//! for listings and may read it without calling the plugin entry.

use crate::abi;
use anyhow::Context as _;
use anyhow::{ensure, Result};
use drasi_contracts::ImplementationIdentity;
use serde::{Deserialize, Serialize};

/// Upper bound of a display name, in characters.
pub const MAX_DISPLAY_NAME_CHARS: usize = 128;
/// Upper bound of a description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 4096;
/// Upper bound of an icon (a name, URL or data URI), in bytes.
pub const MAX_ICON_BYTES: usize = 64 * 1024;
/// Upper bound of each build provenance value, in characters.
pub const MAX_BUILD_VALUE_CHARS: usize = 128;

/// Human-facing presentation of a plugin or one of its factories. Every field
/// is optional; a Host shows its own defaults for missing values.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    /// The name to display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// A description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// An icon name, URL or data URI, interpreted by the Host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl Presentation {
    /// Returns an empty presentation.
    pub fn new() -> Self {
        Self::default()
    }
    /// Sets the display name.
    pub fn with_display_name(mut self, display_name: impl Into<String>) -> Self {
        self.display_name = Some(display_name.into());
        self
    }
    /// Sets the description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
    /// Sets the icon.
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Checks the presentation's lengths and characters.
    ///
    /// # Errors
    ///
    /// Returns an error for a value that is too long or contains forbidden
    /// characters.
    pub fn validate(&self) -> Result<()> {
        if let Some(name) = &self.display_name {
            text("display name", name, MAX_DISPLAY_NAME_CHARS, false)?;
        }
        if let Some(description) = &self.description {
            text("description", description, MAX_DESCRIPTION_CHARS, true)?;
        }
        if let Some(icon) = &self.icon {
            ensure!(
                icon.len() <= MAX_ICON_BYTES,
                "plugin icon exceeds {MAX_ICON_BYTES} bytes"
            );
            ensure!(
                !icon.is_empty() && !icon.chars().any(char::is_whitespace),
                "plugin icon must be a non-empty name, URL or data URI without whitespace"
            );
            ensure!(
                !icon.chars().any(char::is_control),
                "plugin icon contains control characters"
            );
        }
        Ok(())
    }
}

/// Presentation of one declared component, bootstrap or provider factory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryPresentation {
    /// The factory.
    pub implementation: ImplementationIdentity,
    /// Its presentation.
    pub presentation: Presentation,
}

/// Build provenance of a plugin library. Development builds report the stable
/// placeholders `dev` and `dev-build`; release builds, or builds with
/// `DRASI_EMBED_GIT_SHA` / `DRASI_EMBED_BUILD_TIMESTAMP` set, embed the SDK
/// checkout's short commit and an RFC 3339 UTC build time. Plugin authors may
/// supply their own values with [`crate::PluginDefinition::with_build_info`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildInfo {
    /// The `drasi-plugin-sdk` package version.
    pub sdk_version: String,
    /// The `drasi-core-types` package version the plugin was built with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_version: Option<String>,
    /// The source commit the plugin was built from.
    pub git_commit: String,
    /// When the plugin was built, as RFC 3339 UTC.
    pub build_timestamp: String,
}

impl Default for BuildInfo {
    fn default() -> Self {
        Self::sdk()
    }
}

impl BuildInfo {
    /// Returns the provenance this SDK build embedded.
    pub fn sdk() -> Self {
        Self {
            sdk_version: env!("CARGO_PKG_VERSION").into(),
            core_version: Some(drasi_core_types::VERSION.into()),
            git_commit: env!("DRASI_PLUGIN_GIT_COMMIT").into(),
            build_timestamp: env!("DRASI_PLUGIN_BUILD_TIMESTAMP").into(),
        }
    }
    /// Sets the source commit.
    pub fn with_git_commit(mut self, git_commit: impl Into<String>) -> Self {
        self.git_commit = git_commit.into();
        self
    }

    /// Checks the provenance values' lengths and characters.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty, too long or invalid value.
    pub fn validate(&self) -> Result<()> {
        text(
            "SDK version",
            &self.sdk_version,
            MAX_BUILD_VALUE_CHARS,
            false,
        )?;
        if let Some(core_version) = &self.core_version {
            text("core version", core_version, MAX_BUILD_VALUE_CHARS, false)?;
        }
        text("git commit", &self.git_commit, MAX_BUILD_VALUE_CHARS, false)?;
        text(
            "build timestamp",
            &self.build_timestamp,
            MAX_BUILD_VALUE_CHARS,
            false,
        )
    }
}

/// Selects a declared factory by implementation name (when unambiguous) or by
/// its full implementation identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactoryReference {
    /// By implementation name.
    Name(String),
    /// By full implementation identity.
    Implementation(ImplementationIdentity),
}
impl From<&str> for FactoryReference {
    fn from(name: &str) -> Self {
        Self::Name(name.into())
    }
}
impl From<String> for FactoryReference {
    fn from(name: String) -> Self {
        Self::Name(name)
    }
}
impl From<ImplementationIdentity> for FactoryReference {
    fn from(implementation: ImplementationIdentity) -> Self {
        Self::Implementation(implementation)
    }
}
impl From<&ImplementationIdentity> for FactoryReference {
    fn from(implementation: &ImplementationIdentity) -> Self {
        Self::Implementation(implementation.clone())
    }
}

impl FactoryReference {
    /// Resolves the reference against the declared factory identities.
    pub fn resolve<'a>(
        &self,
        declared: impl IntoIterator<Item = &'a ImplementationIdentity>,
    ) -> Result<ImplementationIdentity> {
        let matches: Vec<_> = declared
            .into_iter()
            .filter(|declared| match self {
                Self::Name(name) => declared.name.as_ref() == name,
                Self::Implementation(implementation) => {
                    declared.name == implementation.name
                        && declared.version == implementation.version
                        && implementation
                            .plugin
                            .as_ref()
                            .is_none_or(|plugin| declared.plugin.as_ref() == Some(plugin))
                }
            })
            .collect();
        match matches.as_slice() {
            [declared] => Ok((*declared).clone()),
            [] => anyhow::bail!("presentation names undeclared factory {}", self.name()),
            _ => anyhow::bail!(
                "presentation factory name {} is ambiguous; select it by implementation identity",
                self.name()
            ),
        }
    }
    fn name(&self) -> &str {
        match self {
            Self::Name(name) => name,
            Self::Implementation(implementation) => &implementation.name,
        }
    }
}

/// The plugin information manifest, read without loading the plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginInfo {
    /// The manifest version, [`abi::info::VERSION`](crate::abi::info::VERSION).
    pub version: u32,
    /// The plugin's presentation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Presentation>,
    /// The factories' presentations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub factories: Vec<FactoryPresentation>,
    /// The build provenance.
    pub build: BuildInfo,
}

impl Default for PluginInfo {
    fn default() -> Self {
        Self {
            version: abi::info::VERSION,
            presentation: None,
            factories: Vec::new(),
            build: BuildInfo::sdk(),
        }
    }
}

impl PluginInfo {
    /// Validates the manifest on its own: version, bounded values and unique
    /// factory entries. [`Self::validate_factories`] additionally checks the
    /// entries against the plugin's declared factories.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == abi::info::VERSION,
            "unsupported plugin information version {}",
            self.version
        );
        if let Some(presentation) = &self.presentation {
            presentation.validate()?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for factory in &self.factories {
            factory.implementation.validate()?;
            ensure!(
                seen.insert(&factory.implementation),
                "duplicate presentation for factory {}",
                factory.implementation.name
            );
            factory.presentation.validate().map_err(|error| {
                error.context(format!(
                    "invalid presentation for factory {}",
                    factory.implementation.name
                ))
            })?;
        }
        self.build.validate()
    }

    /// Validates, and requires every factory entry to name a declared component,
    /// bootstrap or provider factory of the plugin.
    pub fn validate_factories<'a>(
        &self,
        declared: impl IntoIterator<Item = &'a ImplementationIdentity>,
    ) -> Result<()> {
        self.validate()?;
        let declared: std::collections::BTreeSet<_> = declared.into_iter().collect();
        for factory in &self.factories {
            ensure!(
                declared.contains(&factory.implementation),
                "presentation names undeclared factory {}",
                factory.implementation.name
            );
        }
        Ok(())
    }

    /// Returns the presentation declared for one factory.
    pub fn factory_presentation(
        &self,
        implementation: &ImplementationIdentity,
    ) -> Option<&Presentation> {
        self.factories
            .iter()
            .find(|factory| &factory.implementation == implementation)
            .map(|factory| &factory.presentation)
    }

    /// Set or replace the presentation of a resolved factory.
    pub(crate) fn set_factory_presentation(
        &mut self,
        implementation: ImplementationIdentity,
        presentation: Presentation,
    ) {
        match self
            .factories
            .iter_mut()
            .find(|factory| factory.implementation == implementation)
        {
            Some(factory) => factory.presentation = presentation,
            None => self.factories.push(FactoryPresentation {
                implementation,
                presentation,
            }),
        }
    }

    /// Encodes the bounded JSON manifest.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            bytes.len() <= abi::MAX_METADATA_BYTES,
            "plugin information exceeds size limit"
        );
        Ok(bytes)
    }

    /// Decodes and validates a JSON manifest (without the factory cross-check).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= abi::MAX_METADATA_BYTES,
            "plugin information exceeds size limit"
        );
        let info: Self = serde_json::from_slice(bytes).context("invalid plugin information")?;
        info.validate()?;
        Ok(info)
    }
}

fn text(what: &str, value: &str, limit: usize, multiline: bool) -> Result<()> {
    ensure!(!value.trim().is_empty(), "plugin {what} is empty");
    ensure!(
        value.chars().count() <= limit,
        "plugin {what} exceeds {limit} characters"
    );
    ensure!(
        !value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t'))),
        "plugin {what} contains control characters"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::PluginIdentity;

    fn identity(name: &str) -> ImplementationIdentity {
        let mut identity = ImplementationIdentity::try_new(name, "1").unwrap();
        identity.plugin = Some(PluginIdentity {
            id: "test/plugin".into(),
            version: "1.0.0".into(),
        });
        identity
    }

    fn info() -> PluginInfo {
        PluginInfo {
            presentation: Some(
                Presentation::new()
                    .with_display_name("Test plugin")
                    .with_description("Line one\nline two")
                    .with_icon("data:image/svg+xml;base64,PHN2Zy8+"),
            ),
            factories: vec![FactoryPresentation {
                implementation: identity("test.source/source"),
                presentation: Presentation::new().with_display_name("Test source"),
            }],
            ..PluginInfo::default()
        }
    }

    #[test]
    fn info_round_trips_through_its_manifest() -> Result<()> {
        let info = info();
        let decoded = PluginInfo::decode(&info.encode()?)?;
        assert_eq!(decoded, info);
        assert_eq!(
            decoded
                .factory_presentation(&identity("test.source/source"))
                .and_then(|presentation| presentation.display_name.as_deref()),
            Some("Test source")
        );
        assert!(!decoded.build.git_commit.is_empty());
        assert!(!decoded.build.build_timestamp.is_empty());
        assert_eq!(decoded.build.sdk_version, env!("CARGO_PKG_VERSION"));
        Ok(())
    }

    #[test]
    fn info_refuses_unbounded_or_control_values() {
        let long = "x".repeat(MAX_DISPLAY_NAME_CHARS + 1);
        for presentation in [
            Presentation::new().with_display_name(long),
            Presentation::new().with_display_name("bad\nname"),
            Presentation::new().with_display_name("  "),
            Presentation::new().with_description("bell\u{7}"),
            Presentation::new().with_description("x".repeat(MAX_DESCRIPTION_CHARS + 1)),
            Presentation::new().with_icon("an icon"),
            Presentation::new().with_icon("x".repeat(MAX_ICON_BYTES + 1)),
        ] {
            let info = PluginInfo {
                presentation: Some(presentation.clone()),
                ..PluginInfo::default()
            };
            assert!(info.validate().is_err(), "{presentation:?}");
        }
        let build = PluginInfo {
            build: BuildInfo::sdk().with_git_commit(""),
            ..PluginInfo::default()
        };
        assert!(build.validate().is_err());
        let version = PluginInfo {
            version: abi::info::VERSION + 1,
            ..PluginInfo::default()
        };
        assert!(version.validate().is_err());
    }

    #[test]
    fn info_refuses_unknown_and_duplicate_factories() {
        let declared = [
            identity("test.source/source"),
            identity("test.bootstrap-provider/bootstrap"),
        ];
        let info = info();
        info.validate_factories(&declared).unwrap();
        let error = info
            .validate_factories(&declared[1..])
            .expect_err("undeclared factory");
        assert!(error
            .to_string()
            .contains("undeclared factory test.source/source"));

        let mut duplicate = info.clone();
        duplicate.factories.push(duplicate.factories[0].clone());
        let error = duplicate.validate().expect_err("duplicate factory");
        assert!(error.to_string().contains("duplicate presentation"));
    }

    #[test]
    fn info_manifest_refuses_unknown_fields() {
        let mut value = serde_json::to_value(info()).unwrap();
        value["presentation"]["colour"] = "red".into();
        assert!(PluginInfo::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn factory_references_resolve_names_and_identities() {
        let declared = [
            identity("test.source/source"),
            identity("test.bootstrap-provider/bootstrap"),
        ];
        assert_eq!(
            FactoryReference::from("test.source/source")
                .resolve(&declared)
                .unwrap(),
            declared[0]
        );
        let bare =
            ImplementationIdentity::try_new("test.bootstrap-provider/bootstrap", "1").unwrap();
        assert_eq!(
            FactoryReference::from(bare).resolve(&declared).unwrap(),
            declared[1]
        );
        assert!(FactoryReference::from("test.source/missing")
            .resolve(&declared)
            .is_err());
        let mut versions = declared.to_vec();
        versions.push(ImplementationIdentity {
            version: "2".into(),
            ..identity("test.source/source")
        });
        assert!(FactoryReference::from("test.source/source")
            .resolve(&versions)
            .is_err());
    }
}
