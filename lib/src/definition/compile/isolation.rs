// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated components (4.6): the `isolation` field of a component. A connection between
//! two groups is refused, because the bridge that carries it is not on the component
//! contract yet (stage 9 of `lib/spec/overhaul/plan.md`). A bootstrap provider and its
//! reader run in one group.

use super::super::{error::Location, BootstrapEntry};
use super::{values, Compiler, Mode};

/// The kind of the bridge source (4.6).
pub(crate) const BRIDGE_SOURCE_KIND: &str = "drasi.source/bridge";
/// The kind of the bridge reaction (4.6).
pub(crate) const BRIDGE_REACTION_KIND: &str = "drasi.reaction/bridge";
/// The field of the subscriber a bridge pair is generated for.
pub(crate) const BRIDGE_FIELD: &str = "inputs";

/// Whether `name` can name an isolation group: 1 to 64 ASCII letters,
/// digits, `-` or `_`.
pub(crate) fn valid_group(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl Compiler<'_, '_> {
    /// Whether a connection from `producer` to `subscriber` crosses an
    /// isolation boundary.
    pub(super) fn crossing(&self, producer: usize, subscriber: usize) -> bool {
        self.members[producer].isolation != self.members[subscriber].isolation
            && !self.without_child_instances()
    }

    /// Whether this host runs no child instance: `isolation` is then refused
    /// when the state is matched (M1.n, M1.m), and its inputs connect as
    /// they would in one instance.
    fn without_child_instances(&self) -> bool {
        self.mode == Mode::Compile
            && (!self.context.host.child_instances
                || self.context.host.temporary_directory.is_none())
    }

    /// Checks the `isolation` section and every component's `isolation`,
    /// and refuses what does not cross an isolation boundary.
    pub(super) fn isolation(&mut self) {
        let definition = self.definition;
        for (name, group) in &definition.isolation {
            let at = Location::root().key("isolation").key(name);
            if !valid_group(name) {
                self.issue(
                    &at,
                    "an isolation group's name is 1 to 64 ASCII letters, digits, `-` or `_`",
                );
            }
            if let Some(description) = &group.description {
                if let Err(message) = values::literal_text(description) {
                    self.issue(&at.key("description"), message);
                }
            }
        }
        let mut bridges_needed = false;
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.kept {
                continue;
            }
            let at = member.location.key("isolation");
            if let Some(group) = member.entry.isolation.clone() {
                if !valid_group(&group) {
                    self.issue(
                        &at,
                        "an isolation group's name is 1 to 64 ASCII letters, digits, `-` or `_`",
                    );
                }
                if crate::application::is_programs_own(&self.members[index].entry.kind) {
                    let name = self.members[index].name;
                    self.issue(
                        &at,
                        format!(
                            "`{name}` requires this process [R3]; it is a component of the program itself, \
                             and `isolation` runs it in another process: remove `isolation`"
                        ),
                    );
                }
                bridges_needed = true;
            }
            self.isolated_references(index);
        }
        if bridges_needed && self.mode == Mode::Compile {
            for kind in [BRIDGE_SOURCE_KIND, BRIDGE_REACTION_KIND] {
                if self
                    .context
                    .component_types
                    .get_by_name(kind, None)
                    .is_err()
                {
                    self.issue(
                        &Location::root().key("isolation"),
                        format!(
                            "an isolated component connects through bridges, and kind `{kind}` is not registered"
                        ),
                    );
                }
            }
        }
    }

    /// Refuses a bootstrap provider of the member at `index` that runs in
    /// another instance.
    fn isolated_references(&mut self, index: usize) {
        let member = &self.members[index];
        let group = member.isolation.clone();
        let location = member.location.clone();
        let entry = member.entry;
        let elsewhere = |this: &Self, name: &str| {
            this.by_name
                .get(name)
                .is_some_and(|&other| this.members[other].isolation != group)
        };
        let mut issues = Vec::new();
        if let Some(BootstrapEntry::Provider(provider)) = &entry.bootstrap {
            if elsewhere(self, &provider.provider) {
                issues.push((
                    location.key("bootstrap"),
                    format!(
                        "bootstrap provider `{}` runs in another instance; a source and its provider run in one instance",
                        provider.provider
                    ),
                ));
            }
        }
        for (at, message) in issues {
            self.issue(&at, message);
        }
    }
}
