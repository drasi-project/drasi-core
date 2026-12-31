// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component whose object the program has built itself.

use std::fmt;

use super::{Bootstrap, Entry};
use crate::contract::{self, Component, ComponentObject, ComponentType};

impl Entry {
    /// A component whose object the program has built itself. DrasiLib runs its life from
    /// then on: it initializes the object, starts and stops it, and disposes it when the
    /// component goes. The program calls no hook of it.
    ///
    /// The object is code, so it is in no definition, and the graph cannot build it again:
    /// after a failure that asks for a new object the program removes the component and adds
    /// it again.
    ///
    /// DrasiLib has the object from the request on, and lets it go once: it disposes and
    /// drops an object whose `initialize` it has called, and it drops any other with no call.
    /// That is so when the request is refused, repeated or only previewed, when the component
    /// goes, and when an all-or-nothing change that adds the component is put back. After a
    /// put-back the component and its object are gone, so the program builds a new object and
    /// sends a new request with it.
    ///
    /// The type `C` does not have to be registered, and it says the kind and the
    /// ports.
    ///
    /// ```
    /// use drasi_contracts::{contract::Component, definition::{Bootstrap, Entry}};
    ///
    /// # fn example<Email: Component>(email: Email) {
    /// let email = Entry::object(email)
    ///     .input("big-orders")
    ///     .bootstrap(Bootstrap::None);
    /// # let _ = email;
    /// # }
    /// ```
    pub fn object<C: Component>(object: C) -> ObjectEntry {
        ObjectEntry {
            entry: Self::kind(C::KIND),
            component: ComponentType::of::<C>(),
            object: object.into_object(),
        }
    }
}

/// The entry of a component with the object that the program built ([`Entry::object`]).
/// It is no text, and there is one of it, as there is one object.
#[must_use]
pub struct ObjectEntry {
    entry: Entry,
    component: contract::Result<ComponentType>,
    object: ComponentObject,
}

impl ObjectEntry {
    /// Adds an input: the name of a component. Inputs are read in the order they are added.
    pub fn input(mut self, producer: impl Into<String>) -> Self {
        self.entry = self.entry.input(producer);
        self
    }

    /// Sets the store for the component's state. Default: the definition's
    /// `defaults.stateStore`, else `memory`. The component cannot outlive its store: when
    /// the store leaves the graph the object is disposed, and no other one can be built.
    pub fn state_store(mut self, store: impl Into<String>) -> Self {
        self.entry = self.entry.state_store(store);
        self
    }

    /// Sets what the component starts from. Default: [`Bootstrap::Inputs`].
    pub fn bootstrap(mut self, bootstrap: Bootstrap) -> Self {
        self.entry = self.entry.bootstrap(bootstrap);
        self
    }

    /// The entry, the type of the component and its object. The type is an error when `C`
    /// is no valid component type.
    pub fn into_parts(self) -> (Entry, contract::Result<ComponentType>, ComponentObject) {
        (self.entry, self.component, self.object)
    }
}

impl fmt::Debug for ObjectEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ObjectEntry({:?})", self.entry)
    }
}
