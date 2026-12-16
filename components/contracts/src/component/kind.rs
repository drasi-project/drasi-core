// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Roles and kinds.
//!
//! A [`Role`] is what a component does in a DrasiLib instance. Drasi defines
//! the eight roles; a plugin cannot add one. A kind is one implementation of
//! a role, written `<publisher>.<role>/<name>`, for example
//! `drasi.source/postgres-changes`. [`Kind`] is its parsed form.

use std::fmt;

use crate::ComponentRole;

/// The publisher of the Drasi project's own kinds, those built into DrasiLib
/// included.
pub const DRASI_PUBLISHER: &str = "drasi";

/// The name of the kind a program implements in its own code, in any role:
/// `drasi.<role>/application`.
pub const APPLICATION_NAME: &str = "application";

/// The kind of the state store that always exists.
pub const MEMORY_STATE_STORE_KIND: &str = "drasi.state-store/memory";

/// Whether a role's components are part of the graph or are used by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RoleGroup {
    /// A component of the graph: it has ports or a lifecycle the graph runs.
    GraphComponent,
    /// A resource: it has no ports, and graph components name the one they use.
    Resource,
}

/// What a component does in a DrasiLib instance.
///
/// The five graph component roles are also [`ComponentRole`], which the
/// graph's own interfaces take because resources have no ports or lifecycle
/// hooks.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Role {
    /// Brings changes into the graph from an external system.
    Source,
    /// Serves the initial data a subscriber needs before live changes.
    BootstrapProvider,
    /// Keeps its state up to date from its inputs and writes changes when
    /// that state changes.
    ContinuousModel,
    /// Delivers its inputs to something outside the graph.
    Reaction,
    /// Runs alongside the graph without data ports.
    Service,
    /// Keeps the state of components: indexed state, key-value state or both.
    StateStore,
    /// Supplies secret values to component configuration.
    SecretStore,
    /// Supplies identities and credentials to components.
    IdentityProvider,
}

impl Role {
    /// Every role: the graph component roles, then the resource roles.
    pub const ALL: [Self; 8] = [
        Self::Source,
        Self::BootstrapProvider,
        Self::ContinuousModel,
        Self::Reaction,
        Self::Service,
        Self::StateStore,
        Self::SecretStore,
        Self::IdentityProvider,
    ];

    /// The role's spelling in JSON and YAML values, such as
    /// `bootstrapProvider`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::BootstrapProvider => "bootstrapProvider",
            Self::ContinuousModel => "continuousModel",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::StateStore => "stateStore",
            Self::SecretStore => "secretStore",
            Self::IdentityProvider => "identityProvider",
        }
    }

    /// The role's spelling in kinds and package names, such as
    /// `bootstrap-provider`.
    pub fn kebab(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::BootstrapProvider => "bootstrap-provider",
            Self::ContinuousModel => "continuous-model",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::StateStore => "state-store",
            Self::SecretStore => "secret-store",
            Self::IdentityProvider => "identity-provider",
        }
    }

    /// The key of the definition section that holds the role's components,
    /// such as `bootstrapProviders`.
    pub fn section(self) -> &'static str {
        match self {
            Self::Source => "sources",
            Self::BootstrapProvider => "bootstrapProviders",
            Self::ContinuousModel => "continuousModels",
            Self::Reaction => "reactions",
            Self::Service => "services",
            Self::StateStore => "stateStores",
            Self::SecretStore => "secretStores",
            Self::IdentityProvider => "identityProviders",
        }
    }

    /// The role in words, such as `bootstrap provider`.
    pub fn words(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::BootstrapProvider => "bootstrap provider",
            Self::ContinuousModel => "continuous model",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::StateStore => "state store",
            Self::SecretStore => "secret store",
            Self::IdentityProvider => "identity provider",
        }
    }

    /// Whether the role's components are graph components or resources.
    pub fn group(self) -> RoleGroup {
        match self {
            Self::Source
            | Self::BootstrapProvider
            | Self::ContinuousModel
            | Self::Reaction
            | Self::Service => RoleGroup::GraphComponent,
            Self::StateStore | Self::SecretStore | Self::IdentityProvider => RoleGroup::Resource,
        }
    }

    /// The role as a resource role; `None` for a graph component role.
    pub fn resource(self) -> Option<ResourceRole> {
        match self {
            Self::StateStore => Some(ResourceRole::StateStore),
            Self::SecretStore => Some(ResourceRole::SecretStore),
            Self::IdentityProvider => Some(ResourceRole::IdentityProvider),
            Self::Source
            | Self::BootstrapProvider
            | Self::ContinuousModel
            | Self::Reaction
            | Self::Service => None,
        }
    }

    /// The role as a graph component role; `None` for a resource role.
    pub fn component(self) -> Option<ComponentRole> {
        match self {
            Self::Source => Some(ComponentRole::Source),
            Self::BootstrapProvider => Some(ComponentRole::BootstrapProvider),
            Self::ContinuousModel => Some(ComponentRole::ContinuousModel),
            Self::Reaction => Some(ComponentRole::Reaction),
            Self::Service => Some(ComponentRole::Service),
            Self::StateStore | Self::SecretStore | Self::IdentityProvider => None,
        }
    }

    /// Parses [`Self::kebab`]'s spelling.
    pub fn from_kebab(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.kebab() == value)
    }

    /// Parses [`Self::as_str`]'s spelling.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == value)
    }

    /// The kind a program implements in its own code in this role:
    /// `drasi.<role>/application`.
    pub fn application_kind(self) -> &'static str {
        match self {
            Self::Source => "drasi.source/application",
            Self::BootstrapProvider => "drasi.bootstrap-provider/application",
            Self::ContinuousModel => "drasi.continuous-model/application",
            Self::Reaction => "drasi.reaction/application",
            Self::Service => "drasi.service/application",
            Self::StateStore => "drasi.state-store/application",
            Self::SecretStore => "drasi.secret-store/application",
            Self::IdentityProvider => "drasi.identity-provider/application",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The role of a resource: a state store, a secret store or an identity
/// provider. A resource has no ports; a definition declares it in its role's
/// section and graph components name the one they use.
///
/// These are the three resource roles of [`Role`]. They are ordered as a
/// definition writes their sections.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ResourceRole {
    /// Keeps the state of components: indexed state, key-value state or both.
    StateStore,
    /// Supplies secret values to component configuration.
    SecretStore,
    /// Supplies identities and credentials to components.
    IdentityProvider,
}

impl ResourceRole {
    /// Every resource role.
    pub const ALL: [Self; 3] = [Self::StateStore, Self::SecretStore, Self::IdentityProvider];

    /// The role among the eight.
    pub const fn role(self) -> Role {
        match self {
            Self::StateStore => Role::StateStore,
            Self::SecretStore => Role::SecretStore,
            Self::IdentityProvider => Role::IdentityProvider,
        }
    }

    /// The role's spelling in JSON and YAML values, such as `stateStore`.
    pub fn as_str(self) -> &'static str {
        self.role().as_str()
    }

    /// The role's spelling in kinds, package names and resource IDs, such as
    /// `state-store`.
    pub fn kebab(self) -> &'static str {
        self.role().kebab()
    }

    /// The key of the definition section that declares the role's resources,
    /// such as `stateStores`.
    pub fn section(self) -> &'static str {
        self.role().section()
    }

    /// The role in words, such as `state store`.
    pub fn words(self) -> &'static str {
        self.role().words()
    }
}

impl fmt::Display for ResourceRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<ResourceRole> for Role {
    fn from(role: ResourceRole) -> Self {
        role.role()
    }
}

impl From<ComponentRole> for Role {
    fn from(role: ComponentRole) -> Self {
        match role {
            ComponentRole::Source => Self::Source,
            ComponentRole::BootstrapProvider => Self::BootstrapProvider,
            ComponentRole::ContinuousModel => Self::ContinuousModel,
            ComponentRole::Reaction => Self::Reaction,
            ComponentRole::Service => Self::Service,
        }
    }
}

/// Why a kind was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KindError {
    /// The text is not `<publisher>.<role>/<name>`.
    #[error("kind `{kind}` is not written <publisher>.<role>/<name>, such as drasi.source/postgres-changes")]
    Form {
        /// The refused kind.
        kind: String,
    },
    /// The publisher is not lowercase kebab case.
    #[error("kind `{kind}` has the publisher `{publisher}`, which is not lowercase words of letters and digits joined by hyphens")]
    Publisher {
        /// The refused kind.
        kind: String,
        /// Its publisher segment.
        publisher: String,
    },
    /// The role segment is not one of the eight roles.
    #[error("kind `{kind}` has the role `{role}`, which is not one of source, bootstrap-provider, continuous-model, reaction, service, state-store, secret-store or identity-provider")]
    UnknownRole {
        /// The refused kind.
        kind: String,
        /// Its role segment.
        role: String,
    },
    /// The name is not lowercase kebab case.
    #[error("kind `{kind}` has the name `{name}`, which is not lowercase words of letters and digits joined by hyphens")]
    Name {
        /// The refused kind.
        kind: String,
        /// Its name segment.
        name: String,
    },
    /// The kind names one role and is used as another.
    #[error("kind `{kind}` is a {named} kind and cannot be used as a {used}")]
    RoleMismatch {
        /// The refused kind.
        kind: String,
        /// The role in the kind, in words.
        named: &'static str,
        /// The role it was used as, in words.
        used: &'static str,
    },
    /// A plugin package named for one role provides a kind of another.
    #[error("plugin package `{package}` is named for the {named} role and provides the {role} kind `{kind}`: a package that provides kinds of several roles carries no role in its name")]
    PackageRole {
        /// The plugin package.
        package: String,
        /// The role in the package's name, in words.
        named: &'static str,
        /// The refused kind.
        kind: String,
        /// The kind's role, in words.
        role: &'static str,
    },
}

/// The prefix of every plugin package name: `drasi-<name>`.
pub const PACKAGE_PREFIX: &str = "drasi-";

/// The role a plugin package is named for: `drasi-<role>-<name>` is named
/// for `<role>`, written as in a kind (`drasi-bootstrap-provider-postgres`).
/// Any other package name carries no role.
pub fn package_role(package: &str) -> Option<Role> {
    let name = package.strip_prefix(PACKAGE_PREFIX)?;
    Role::ALL.into_iter().find(|role| {
        name.strip_prefix(role.kebab())
            .is_some_and(|rest| rest.starts_with('-'))
    })
}

/// Checks a kind against the name of the plugin package that provides it. A
/// package named for a role provides kinds of that role only; a package that
/// provides kinds of several roles carries no role in its name
/// (`drasi-mock`). Nothing reads a kind's role from a package name: this is
/// the one check of the name.
///
/// # Errors
///
/// Returns [`KindError::PackageRole`] when `package` is named for a role
/// other than `role`.
pub fn check_package_role(
    package: &str,
    kind: &str,
    role: impl Into<Role>,
) -> Result<(), KindError> {
    let role = role.into();
    match package_role(package) {
        Some(named) if named != role => Err(KindError::PackageRole {
            package: package.to_owned(),
            named: named.words(),
            kind: kind.to_owned(),
            role: role.words(),
        }),
        _ => Ok(()),
    }
}

/// A parsed kind: `<publisher>.<role>/<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Kind<'a> {
    text: &'a str,
    publisher: &'a str,
    role: Role,
    name: &'a str,
}

/// Whether `value` is lowercase words of letters and digits joined by single
/// hyphens.
fn is_kebab(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

impl<'a> Kind<'a> {
    /// Parses a kind.
    ///
    /// # Errors
    ///
    /// Returns the first rule the text breaks: its form, its publisher, its
    /// role or its name.
    pub fn parse(text: &'a str) -> Result<Self, KindError> {
        let form = || KindError::Form {
            kind: text.to_owned(),
        };
        let (publisher, rest) = text.split_once('.').ok_or_else(form)?;
        let (role, name) = rest.split_once('/').ok_or_else(form)?;
        if !is_kebab(publisher) {
            return Err(KindError::Publisher {
                kind: text.to_owned(),
                publisher: publisher.to_owned(),
            });
        }
        let Some(role) = Role::from_kebab(role) else {
            return Err(KindError::UnknownRole {
                kind: text.to_owned(),
                role: role.to_owned(),
            });
        };
        if !is_kebab(name) {
            return Err(KindError::Name {
                kind: text.to_owned(),
                name: name.to_owned(),
            });
        }
        Ok(Self {
            text,
            publisher,
            role,
            name,
        })
    }

    /// Parses a kind used in `role`.
    ///
    /// # Errors
    ///
    /// Returns [`Self::parse`]'s errors, and [`KindError::RoleMismatch`] when
    /// the kind names another role.
    pub fn parse_as(text: &'a str, role: impl Into<Role>) -> Result<Self, KindError> {
        let kind = Self::parse(text)?;
        kind.check_role(role)?;
        Ok(kind)
    }

    /// Checks that the kind names `role`.
    ///
    /// # Errors
    ///
    /// Returns [`KindError::RoleMismatch`] when it names another role.
    pub fn check_role(&self, role: impl Into<Role>) -> Result<(), KindError> {
        let used = role.into();
        if self.role == used {
            Ok(())
        } else {
            Err(KindError::RoleMismatch {
                kind: self.text.to_owned(),
                named: self.role.words(),
                used: used.words(),
            })
        }
    }

    /// The whole kind as written.
    pub fn as_str(&self) -> &'a str {
        self.text
    }

    /// The publisher, such as `drasi`.
    pub fn publisher(&self) -> &'a str {
        self.publisher
    }

    /// The role the kind implements.
    pub fn role(&self) -> Role {
        self.role
    }

    /// The name within the publisher and role, such as `postgres-changes`.
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// Whether this is the kind a program implements in its own code,
    /// `drasi.<role>/application`.
    pub fn is_application(&self) -> bool {
        self.publisher == DRASI_PUBLISHER && self.name == APPLICATION_NAME
    }
}

impl fmt::Display for Kind<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text)
    }
}

/// Whether `kind` is the kind a program implements in its own code, in any
/// role: `drasi.<role>/application`.
pub fn is_application_kind(kind: &str) -> bool {
    Kind::parse(kind).is_ok_and(|kind| kind.is_application())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_parses_into_publisher_role_and_name() -> Result<(), KindError> {
        let kind = Kind::parse("drasi.source/postgres-changes")?;
        assert_eq!(kind.publisher(), "drasi");
        assert_eq!(kind.role(), Role::Source);
        assert_eq!(kind.name(), "postgres-changes");
        assert_eq!(kind.to_string(), "drasi.source/postgres-changes");

        let kind = Kind::parse("acme.bootstrap-provider/kafka-topic")?;
        assert_eq!(kind.publisher(), "acme");
        assert_eq!(kind.role(), Role::BootstrapProvider);
        Ok(())
    }

    #[test]
    fn a_package_named_for_a_role_provides_kinds_of_that_role_only() {
        for role in Role::ALL {
            let package = format!("drasi-{}-fixture", role.kebab());
            assert_eq!(package_role(&package), Some(role), "{package}");
            for other in Role::ALL {
                let checked = check_package_role(&package, other.application_kind(), other);
                assert_eq!(checked.is_ok(), other == role, "{package} {other}");
            }
        }
        // A package that carries no role provides kinds of any role. A role
        // uses its full spelling after `drasi-`, not an abbreviation.
        for package in [
            "drasi-mock",
            "drasi-kafka",
            "drasi-source",
            "drasi-sourcery-kit",
            "drasi-bootstrap-postgres",
            "drasi-continuous-query",
            "drasi-identity-azure",
            "acme-source-kafka",
        ] {
            assert_eq!(package_role(package), None, "{package}");
            for role in Role::ALL {
                assert_eq!(
                    check_package_role(package, role.application_kind(), role),
                    Ok(())
                );
            }
        }
        let refused = check_package_role(
            "drasi-source-mock",
            "drasi.bootstrap-provider/mock",
            Role::BootstrapProvider,
        )
        .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "plugin package `drasi-source-mock` is named for the source role and provides the \
             bootstrap provider kind `drasi.bootstrap-provider/mock`: a package that provides \
             kinds of several roles carries no role in its name"
        );
    }

    #[test]
    fn every_role_round_trips_through_its_spellings() {
        for role in Role::ALL {
            assert_eq!(Role::from_kebab(role.kebab()), Some(role));
            assert_eq!(Role::parse(role.as_str()), Some(role));
            let kind = role.application_kind();
            let parsed = Kind::parse(kind).unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(parsed.role(), role);
            assert!(parsed.is_application());
            assert!(is_application_kind(kind));
        }
        assert_eq!(
            Kind::parse(MEMORY_STATE_STORE_KIND).map(|kind| kind.role()),
            Ok(Role::StateStore)
        );
    }

    #[test]
    fn a_kind_that_breaks_the_form_is_refused_with_its_reason() {
        let refused = |text: &str| Kind::parse(text).expect_err(text);
        assert!(matches!(refused("postgres"), KindError::Form { .. }));
        assert!(matches!(refused("drasi.source"), KindError::Form { .. }));
        assert!(matches!(
            refused("drasi.postgres/changes"),
            KindError::UnknownRole { role, .. } if role == "postgres"
        ));
        assert!(matches!(
            refused("Drasi.source/changes"),
            KindError::Publisher { .. }
        ));
        assert!(matches!(
            refused(".source/changes"),
            KindError::Publisher { .. }
        ));
        // The publisher follows the name's rule, and its message says so.
        assert_eq!(
            refused("acme-.source/changes").to_string(),
            "kind `acme-.source/changes` has the publisher `acme-`, which is not lowercase words of letters and digits joined by hyphens"
        );
        assert!(Kind::parse("acme-labs.source/changes").is_ok());
        assert!(matches!(
            refused("drasi.source/Changes"),
            KindError::Name { .. }
        ));
        assert!(matches!(
            refused("drasi.source/a/b"),
            KindError::Name { .. }
        ));
        assert!(matches!(refused("drasi.source/"), KindError::Name { .. }));
        assert!(matches!(
            refused("drasi.continuousModel/query"),
            KindError::UnknownRole { .. }
        ));
    }

    #[test]
    fn a_kind_used_in_another_role_is_refused() {
        let error = Kind::parse_as("drasi.reaction/http", ComponentRole::Source)
            .expect_err("a reaction kind used as a source");
        assert_eq!(
            error.to_string(),
            "kind `drasi.reaction/http` is a reaction kind and cannot be used as a source"
        );
        assert!(Kind::parse_as("drasi.reaction/http", Role::Reaction).is_ok());
    }

    #[test]
    fn graph_component_roles_convert_both_ways() {
        for role in Role::ALL {
            match role.component() {
                Some(component) => {
                    assert_eq!(role.group(), RoleGroup::GraphComponent);
                    assert_eq!(Role::from(component), role);
                }
                None => assert_eq!(role.group(), RoleGroup::Resource),
            }
        }
    }
}
