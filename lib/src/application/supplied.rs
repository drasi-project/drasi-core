// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An object that the program has built itself ([`Entry::object`]).
//!
//! The graph knows it as a component type of its own, a version of the kind that is there
//! for this one component and gives its object once. So everything that asks a component
//! type, such as the compiler of a definition or a reader that is matched again, asks this
//! one in the same way.
//!
//! [`Entry::object`]: crate::Entry::object

use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex},
};

use drasi_contracts::{
    contract::{self, Build, ComponentObject, ComponentType, StateView},
    sync::MutexExt as _,
};
use serde_json::{json, Value};

use super::Builds;
use crate::graph::{
    component_type::{ContractType, TypeDescription},
    ImplementationIdentity,
};

/// What the versions of these types begin with. No version of a plugin does.
const VERSION: &str = "supplied:";

/// What a program does about such a component, whatever has gone wrong with it.
pub(crate) const ADD_AGAIN: &str = "remove it and add it again";

/// Whether the program supplied the object of the component with this implementation.
pub(crate) fn is_supplied(implementation: &ImplementationIdentity) -> bool {
    is_version_of_supplied(&implementation.version)
}

/// Whether `version` is that of a component whose object the program supplied.
pub(crate) fn is_version_of_supplied(version: &str) -> bool {
    version.starts_with(VERSION)
}

/// The place of the one object, which is empty from the build on.
struct Slot(Mutex<Option<ComponentObject>>);

impl Builds for Slot {
    fn build(&self, _: &Value, _: &Build, _: StateView) -> contract::Result<ComponentObject> {
        self.0.lock_recover().take().ok_or_else(|| {
            contract::Error::permanent(format!(
                "the program supplied its object, and the graph cannot build another one; \
                 {ADD_AGAIN}"
            ))
        })
    }

    fn has_no_object(&self) -> bool {
        self.0.lock_recover().is_none()
    }
}

/// An object of the program on its way into the graph.
#[derive(Clone)]
pub(crate) struct SuppliedObject {
    component_type: Arc<dyn TypeDescription>,
    slot: Arc<Slot>,
}

impl SuppliedObject {
    /// # Errors
    ///
    /// Returns why the entry cannot have this object: the type is not valid, or its ports
    /// need settings, which such an entry has none of.
    pub(crate) fn new(
        component: contract::Result<ComponentType>,
        object: ComponentObject,
    ) -> Result<Self, String> {
        let component = component.map_err(|error| error.to_string())?;
        component.ports(&json!({})).map_err(|error| {
            format!(
                "the ports of `{}` cannot be known without its settings, and an object has none \
                 in its entry ({error}); register the type with `with_component` and write an \
                 entry with its settings",
                component.kind()
            )
        })?;
        let slot = Arc::new(Slot(Mutex::new(Some(object))));
        let version = format!("{VERSION}{}", uuid::Uuid::new_v4());
        let component_type = ContractType::new(component, Some(slot.clone()))
            .and_then(|component_type| component_type.with_version(&version))
            .map_err(|error| format!("{error:#}"))?;
        Ok(Self {
            component_type: Arc::new(component_type),
            slot,
        })
    }

    pub(crate) fn component_type(&self) -> &Arc<dyn TypeDescription> {
        &self.component_type
    }

    pub(crate) fn implementation(&self) -> &ImplementationIdentity {
        &self.component_type.descriptor().implementation
    }

    /// Drops the object when the graph has not taken it. No hook of it was called, so
    /// there is nothing to dispose.
    pub(crate) fn release(&self) {
        let object = self.slot.0.lock_recover().take();
        // It is code of the program, and the one who releases it goes on.
        if catch_unwind(AssertUnwindSafe(|| drop(object))).is_err() {
            log::error!("An object that the program supplied panicked when it was dropped");
        }
    }
}

impl std::fmt::Debug for SuppliedObject {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "SuppliedObject({})", self.implementation().name)
    }
}

/// The digest of a request has only that there is an object, so a repeated request is the
/// same one with another object.
impl serde::Serialize for SuppliedObject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.implementation().name)
    }
}
