// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_contracts::{contract::prelude::*, sync::MutexExt as _};
use futures::future::BoxFuture;
use serde::de::DeserializeOwned;

use super::{only_drasi_lib, Builds, NoSettings, Program};
use crate::builder::{Bootstrap, Entry};

/// The function of the program that a reaction runs for each change. [`on_change`] makes
/// it.
#[derive(Clone)]
pub struct Function(Arc<dyn Fn(Change) -> BoxFuture<'static, Result<()>> + Send + Sync>);

/// One change of a row, with the row as a type of the program.
#[derive(Debug, Clone, PartialEq)]
pub enum RowChange<T> {
    /// The row is new.
    Added(T),
    /// The row has new contents.
    Updated {
        /// The row before the change.
        before: T,
        /// The row after it.
        after: T,
    },
    /// The row is gone.
    Removed(T),
}

impl<T: DeserializeOwned> RowChange<T> {
    /// # Errors
    ///
    /// Returns a permanent error for a row that does not fit `T`, and for a change of a
    /// row that does not say what the row was before.
    pub(super) fn of(change: &Change) -> Result<Self> {
        match (change.before(), change.item()) {
            (None, Some(row)) if change.is_insert() => Ok(Self::Added(read(row)?)),
            (Some(before), Some(after)) => Ok(Self::Updated {
                before: read(before)?,
                after: read(after)?,
            }),
            (Some(row), None) => Ok(Self::Removed(read(row)?)),
            _ => Err(Error::permanent(format!(
                "`{}` has changed, and its sender does not say what it was before: put a \
                 Continuous Query between the two",
                change.id()
            ))),
        }
    }
}

/// # Errors
///
/// Returns a permanent error for a row that does not fit `T`.
pub(super) fn read<T: DeserializeOwned>(row: &Item) -> Result<T> {
    match row {
        Item::Node(node) => node.to(),
        Item::Relation(relation) => relation.to(),
        Item::Row(row) => row.to(),
    }
}

/// A reaction that runs `function` for each change of its inputs, one after the other,
/// with the row as a `T`. What it starts with comes as [`RowChange::Added`]. When the
/// function returns an error, the reaction fails, and the graph gives the change again
/// when it has started it again.
///
/// The function is code, so the definition does not have it. After a restart the entry
/// comes from the configuration store, and the program gives the function again with the
/// same call on the builder. Without it the reaction waits, and
/// [`needs_fixing`](crate::DrasiLib::needs_fixing) says so.
///
/// ```no_run
/// use drasi_lib::{application::{on_change, RowChange}, Bootstrap, DrasiLib};
///
/// #[derive(serde::Deserialize)]
/// struct Order { id: String, total: f64 }
///
/// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
/// let mail = on_change(|change: RowChange<Order>| async move {
///     if let RowChange::Added(order) = change {
///         println!("{} {}", order.id, order.total);
///     }
///     Ok(())
/// })
/// .input("big-orders")
/// .bootstrap(Bootstrap::None);
/// core.add_reaction("email", mail).await?;
/// # Ok(())
/// # }
/// ```
pub fn on_change<T, F, Done>(function: F) -> OnChange
where
    T: DeserializeOwned + Send + 'static,
    F: Fn(RowChange<T>) -> Done + Send + Sync + 'static,
    Done: Future<Output = Result<()>> + Send + 'static,
{
    OnChange {
        entry: Entry::kind(Runs::KIND),
        function: Function(Arc::new(move |change| match RowChange::of(&change) {
            Ok(change) => Box::pin(function(change)),
            Err(error) => Box::pin(async { Err(error) }),
        })),
    }
}

/// The entry of a reaction that runs a function of the program ([`on_change`]), with
/// the function.
#[derive(Clone)]
#[must_use]
pub struct OnChange {
    pub(crate) entry: Entry,
    pub(crate) function: Function,
}

impl std::fmt::Debug for OnChange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "OnChange({:?})", self.entry)
    }
}

impl OnChange {
    /// Adds an input: the name of a component.
    pub fn input(mut self, sender: impl Into<String>) -> Self {
        self.entry = self.entry.input(sender);
        self
    }

    /// Sets what it starts from. Default: [`Bootstrap::Inputs`].
    pub fn bootstrap(mut self, bootstrap: Bootstrap) -> Self {
        self.entry = self.entry.bootstrap(bootstrap);
        self
    }
}

/// The reaction that runs a function of the program: `drasi.reaction/application`.
pub(super) struct Runs(Function);

#[component("drasi/application")]
impl Reaction for Runs {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.inputs();
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        only_drasi_lib()
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        for change in record.changes() {
            (self.0 .0)(change.clone()).await?;
        }
        Ok(())
    }
}

/// Builds the reactions that run a function of the program.
pub(super) struct Functions(pub(super) Program);

impl Builds for Functions {
    fn build(
        &self,
        _: &serde_json::Value,
        build: &Build,
        _: StateView,
    ) -> Result<drasi_contracts::contract::ComponentObject> {
        let function = self.0 .0.functions.lock_recover().get(&build.name).cloned();
        let missing = || Error::permanent(format!("the function of `{}` is missing", build.name));
        Ok(Runs(function.ok_or_else(missing)?).into_object())
    }

    fn waits_for_function(&self, name: &str) -> bool {
        !self.0 .0.functions.lock_recover().contains_key(name)
    }
}
