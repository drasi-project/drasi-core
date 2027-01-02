// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! With which settings and inputs the data of a component was made (G6, P10).
//!
//! In a store that outlives the process there is a record beside the data of each component:
//! its entry as the configuration store writes it, its inputs and its beginning. Whoever
//! opens the data for an object compares the record with what the configuration says now
//! ([`ComponentStore::open`](super::ComponentStore::open)). The data stays when nothing has
//! changed, and when the change from the one to the other keeps it, by the question that the
//! planner asks for a change ([`plan_by_loss`]). Everything else is emptied: data of other
//! settings, of other inputs or of an earlier beginning, data without a record or with one of
//! another version, and data of which the type gives no answer.
//!
//! **The order of an emptying.** The old record goes, then the data, then the new record is
//! written, and then the data is opened. So no record ever says of data what is not true, and
//! an emptying that was cut is done again. An object that works gets new settings after the
//! record has them: the other way round, a process that ends in between leaves data of settings
//! that no record has. An object at rest writes no data, and its start writes the record first.
//! An object also goes on when another component has the name of a sender of it, and its data
//! does not (P5, B6): its next start empties that.
//!
//! **The beginning** is for the cases in which the settings and the inputs are the same, and the
//! data goes all the same: the word `begin_again`, a component that comes back to a store that
//! it had left, and one that comes back to the graph with its ID. The configuration has the
//! request with which the data of a component began
//! ([`DesiredTopology::beginnings`](crate::graph::DesiredTopology)), and the record has it too.
//! A component that comes back before its removal has taken its object stays with its data (P5).
//! The record gets the new beginning then, without a start of the component.
//!
//! **The place of a record.** The records of an instance are together in one partition of the
//! store, and each is a key of its own, so nobody reads and writes a list. With a partition
//! for each record, the start of 100 components over RocksDB takes twice as long. Only a
//! component that a child instance runs has a partition for its record ([`Part`]): RocksDB
//! gives a partition to one process, and the child is another process than its parent. A
//! record is never in the partition of the data: RocksDB can open a database that it had begun
//! to delete, and then it has the record and the data from before.
//!
//! **In a logged graph** the log has the record, in one row with the data of the component, and the
//! runner keeps it. It is compared in the same way before the runner gets an object
//! ([`Configured::of_the_log`]). The write that erases the data has no record, and the one with which
//! the component begins again has the new one. New settings and a start change the record alone
//! ([`Configured::goes_on_in_the_log`]), and it goes with the next write of the component, or with one
//! of its own when it has another beginning. So no call waits for the log because of a record, and the
//! log never has what an object made with new settings without them.
//!
//! A call in a partition can be cut, and then nobody knows what it has done. So what a record
//! says is remembered only after a call that has ended, and is read again otherwise. A start
//! of a component that has the same configuration as before does not wait for the store.

use std::{
    collections::{BTreeMap, BTreeSet},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
};

use drasi_contracts::{contract::Loss, FlowSettings, StartsFrom};
use drasi_core::{
    graph::{StateStore, StorageOwner, Transaction},
    interface::{ElementIndex, IndexError},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue},
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::graph::{
    component_type::{PlannedChange, TypeDescription},
    plan_by_loss, ComponentId, ComponentName, ComponentSpecification, EdgeDefinition,
};

/// The form of a record.
const VERSION: u32 = 1;
/// What a store has of a component: its data, and the record of it.
const DATA: &str = "data";
const RECORDS: &str = "made-with";

/// The part of a store for one instance, or for the child instance that runs an isolation
/// group of it. Instances can share a store, and every instance has the same graph ID, so the
/// scope of a partition names the instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    instance: Arc<str>,
    graph: Arc<str>,
    group: Option<Arc<str>>,
}

impl Part {
    pub(crate) fn new(instance: &str, graph: &str, group: Option<&str>) -> Self {
        Self {
            instance: instance.into(),
            graph: graph.into(),
            group: group.map(Into::into),
        }
    }

    /// The part of this instance, or of a group of it, whose components have their data in
    /// partitions of this scope, or each a partition of this scope for its record alone.
    pub(crate) fn of_scope(instance: &str, graph: &str, scope: &str) -> Option<Self> {
        let own = Self::new(instance, graph, None);
        if scope == own.scope(DATA) {
            return Some(own);
        }
        let group_in = |of: &str| scope.strip_prefix(&own.scope(of))?.strip_prefix('/');
        let group = group_in(DATA).or_else(|| group_in(RECORDS))?;
        Some(Self::new(instance, graph, Some(group)))
    }

    fn scope(&self, of: &str) -> String {
        let (instance, graph) = (&self.instance, &self.graph);
        let own = format!("{of}/{}/{instance}/{graph}", instance.len());
        match &self.group {
            Some(group) => format!("{own}/{group}"),
            None => own,
        }
    }

    /// The partition with the data of a component.
    pub(crate) fn data_of(&self, component: &ComponentId) -> StorageOwner {
        StorageOwner {
            scope: self.scope(DATA),
            owner: component.clone(),
        }
    }

    /// The partition with the record of a component, and whether no other record is there.
    fn record_of(&self, component: &ComponentId) -> Result<(StorageOwner, bool), IndexError> {
        let is_alone = self.group.is_some();
        let owner = match is_alone {
            true => component.clone(),
            false => {
                let namespace = ComponentId::try_new("4970a5d6-45f1-5a0f-906f-3f164bccdc71");
                let shared = namespace.and_then(|it| ComponentId::derive_owned(&it, RECORDS));
                shared.map_err(IndexError::other)?
            }
        };
        let scope = self.scope(RECORDS);
        Ok((StorageOwner { scope, owner }, is_alone))
    }
}

/// The beginning of the data of a component, as the configuration has it
/// (`management/beginnings.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Beginning {
    /// The isolation group of the component, when this is the child instance that runs it.
    pub(crate) group: Option<Arc<str>>,
    /// None when the configuration is in memory and the component is the first one with its ID
    /// in this process.
    pub(crate) id: Option<Arc<str>>,
    /// The component has left the configuration, and its object is there only to erase. Its
    /// inputs are not known any more.
    pub(crate) has_left: bool,
}

/// What a record says of the data of a component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MadeWith {
    version: u32,
    /// None when the configuration had none.
    beginning: Option<Arc<str>>,
    entry: ComponentSpecification,
    /// None when a part was missing that the component reads: it has not started since its
    /// data was emptied.
    inputs: Option<BTreeSet<EdgeDefinition>>,
    /// The bootstrap provider by its name, when the graph had it.
    provider: Option<ComponentName>,
}

/// A component with its configuration of now, for which a store opens.
#[derive(Clone)]
pub(crate) struct Configured {
    pub(crate) part: Part,
    pub(crate) name: ComponentName,
    /// None when it is not installed.
    pub(crate) component_type: Option<Arc<dyn TypeDescription>>,
    pub(crate) entry: ComponentSpecification,
    pub(crate) beginning: Option<Arc<str>>,
    pub(crate) inputs: BTreeSet<EdgeDefinition>,
    /// The name of the bootstrap provider that the graph has for it.
    pub(crate) provider: Option<ComponentName>,
    /// The graph does not have all that the component names (T2), so it does not start, and
    /// its inputs are not all known.
    pub(crate) waits: bool,
}

impl Configured {
    /// The partition with the data of the component.
    pub(super) fn data(&self) -> StorageOwner {
        self.part.data_of(self.entry.descriptor.id())
    }

    /// The record of the data that this configuration makes.
    fn record(&self) -> MadeWith {
        MadeWith {
            version: VERSION,
            beginning: self.beginning.clone(),
            entry: self.entry.clone(),
            inputs: (!self.waits).then(|| self.inputs.clone()),
            provider: self.provider.clone(),
        }
    }

    /// The record of the data from now on, and whether the data that has the record `old` stays.
    /// Nobody knows whose data one without a record is, so that is lost.
    fn record_from(&self, old: Option<&MadeWith>) -> (MadeWith, bool) {
        match old.and_then(|old| self.goes_on_from(old)) {
            Some(record) => (record, true),
            None => (self.record(), false),
        }
    }

    /// The same for the log of a logged graph, which has the record as bytes with the data
    /// (`engine/controller/data_flow/logged.rs`).
    ///
    /// # Errors
    ///
    /// Returns an error for a configuration that has no written form.
    pub(crate) fn of_the_log(&self, old: Option<&[u8]>) -> serde_json::Result<(Arc<[u8]>, bool)> {
        let old = old.and_then(MadeWith::read);
        let (record, stays) = self.record_from(old.as_ref());
        if !stays && old.is_some() {
            log::info!(
                "The log has data of {} that its configuration did not make. It is emptied",
                self.entry.descriptor.id()
            );
        }
        Ok((serde_json::to_vec(&record)?.into(), stays))
    }

    /// The record of data in the log that stays: the graph has decided that these settings keep it.
    /// The second value says whether the log needs it at once, because the next process would not
    /// take the data with the old one: the component has another beginning.
    ///
    /// # Errors
    ///
    /// Returns an error for a configuration that has no written form.
    pub(crate) fn goes_on_in_the_log(
        &self,
        old: Option<&[u8]>,
    ) -> serde_json::Result<(Arc<[u8]>, bool)> {
        let old = old.and_then(MadeWith::read);
        let is_another_life = old.as_ref().is_some_and(|old| self.is_another_life(old));
        let record = old.map_or_else(|| self.record(), |old| self.record_after(&old));
        Ok((serde_json::to_vec(&record)?.into(), is_another_life))
    }

    /// The component has another beginning than the data of `old`. A configuration in memory has
    /// none at first, and then only the settings and the inputs say whose data it is.
    fn is_another_life(&self, old: &MadeWith) -> bool {
        self.beginning.is_some() && self.beginning != old.beginning
    }

    /// The record of data that `old` made and that stays. What this configuration does not
    /// know now is as it was.
    fn record_after(&self, old: &MadeWith) -> MadeWith {
        let new = self.record();
        MadeWith {
            inputs: new.inputs.or_else(|| old.inputs.clone()),
            provider: new.provider.or_else(|| old.provider.clone()),
            ..new
        }
    }

    /// The record of data that `old` made and that stays, or None when it is lost.
    fn goes_on_from(&self, old: &MadeWith) -> Option<MadeWith> {
        let is_another_kind = self.entry.implementation.name != old.entry.implementation.name;
        if old.version != VERSION || self.is_another_life(old) || is_another_kind {
            return None;
        }
        let inputs_changed = self.has_other_inputs(old);
        let old_entry = self.with_the_way_to_start(old);
        // A type is asked about changes only, and it can refuse each of them.
        if old_entry != self.entry || inputs_changed {
            let change = PlannedChange {
                instance_id: &self.part.instance,
                name: self.name.as_str(),
                old: &old_entry,
                new: &self.entry,
                inputs_changed,
            };
            let component_type = self.component_type.as_deref()?;
            let answer = catch_unwind(AssertUnwindSafe(|| plan_by_loss(component_type, &change)));
            let Ok(Ok(Loss::None | Loss::Object)) = answer else {
                return None;
            };
        }
        Some(self.record_after(old))
    }

    /// Whether it reads other components than those that gave the data of `old`. What is not known
    /// now is compared when the component starts.
    fn has_other_inputs(&self, old: &MadeWith) -> bool {
        !self.waits && old.inputs.as_ref().is_some_and(|it| *it != self.inputs)
    }

    /// The entry of `old`, with the bootstrap provider of now when that has the same name or is
    /// away. It is no sender (K2), so it can leave and come back with another ID.
    fn with_the_way_to_start(&self, old: &MadeWith) -> ComponentSpecification {
        let mut entry = old.entry.clone();
        let (then, now) = (entry.descriptor.flow(), self.entry.descriptor.flow());
        let is_provided = |flow: &FlowSettings| matches!(flow.starts_from, StartsFrom::Provider(_));
        let is_another = { old.provider.as_ref().zip(self.provider.as_ref()) }
            .is_some_and(|(then, now)| then != now);
        if is_provided(then) && is_provided(now) && !is_another {
            let flow = FlowSettings {
                starts_from: now.starts_from.clone(),
                ..then.clone()
            };
            entry.descriptor = entry.descriptor.with_flow(flow);
        }
        entry
    }
}

impl MadeWith {
    /// None for a record that this program cannot read: it says nothing of the data.
    fn read(record: &[u8]) -> Option<Self> {
        serde_json::from_slice(record).ok()
    }
}

fn key(component: &ComponentId) -> ElementReference {
    ElementReference::new("drasi.made-with", component.as_str())
}

/// The record of the data of one component in a store.
pub(crate) struct Record {
    store: Arc<dyn StateStore>,
    component: ComponentId,
    /// The partition that has it.
    place: StorageOwner,
    /// Whether no other record is there.
    is_alone: bool,
    /// None while the partition is closed.
    opened: Option<Transaction>,
    /// What the record says, when that is known.
    known: Option<Arc<MadeWith>>,
}

impl Record {
    /// # Errors
    ///
    /// Returns an error for an ID that cannot own a partition.
    pub(crate) fn of(
        store: Arc<dyn StateStore>,
        part: &Part,
        component: &ComponentId,
    ) -> Result<Self, IndexError> {
        let (place, is_alone) = part.record_of(component)?;
        Ok(Self {
            store,
            component: component.clone(),
            place,
            is_alone,
            opened: None,
            known: None,
        })
    }

    /// The open partition, and its index. Its transaction takes no call after one that was cut
    /// or whose commit failed, and then the partition is opened again.
    async fn partition(&mut self) -> Result<(&Transaction, Arc<dyn ElementIndex>), IndexError> {
        let is_usable = |opened: &Transaction| !opened.recovery_required();
        if !self.opened.as_ref().is_none_or(is_usable) {
            self.close().await?;
        }
        let opened = match self.opened.take() {
            Some(opened) => opened,
            None => {
                let StorageOwner { scope, owner } = &self.place;
                Transaction::for_processing(self.store.create_indexes(scope, owner).await?)
            }
        };
        let index = opened.resources().indexes().element_index.clone();
        Ok((self.opened.insert(opened), index))
    }

    /// None also for a record that this program cannot read: it says nothing of the data.
    async fn read(&mut self) -> Result<Option<Arc<MadeWith>>, IndexError> {
        if self.known.is_some() {
            return Ok(self.known.clone());
        }
        let key = key(&self.component);
        let (partition, index) = self.partition().await?;
        let read = async { Ok(index.get_element(&key).await?) };
        let element = partition.run(read).await.map_err(IndexError::other)?;
        let Some(Element::Node { properties, .. }) = element.as_deref() else {
            return Ok(None);
        };
        let Some(ElementValue::String(text)) = properties.get("record") else {
            return Ok(None);
        };
        self.known = MadeWith::read(text.as_bytes()).map(Arc::new);
        Ok(self.known.clone())
    }

    async fn write(&mut self, record: MadeWith) -> Result<(), IndexError> {
        self.known = None;
        let text = serde_json::to_string(&record).map_err(IndexError::other)?;
        let mut properties = ElementPropertyMap::new();
        properties.insert("record", ElementValue::String(text.into()));
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: key(&self.component),
                labels: Arc::from([]),
                effective_from: 0,
            },
            properties,
        };
        let (partition, index) = self.partition().await?;
        let write = async { Ok(index.set_element(&element, &Vec::new()).await?) };
        partition.run(write).await.map_err(IndexError::other)?;
        self.known = Some(Arc::new(record));
        Ok(())
    }

    /// Opens the record of the component, and empties its data in `store` when that is not of
    /// the configuration of now. The second value says whether the data has stayed.
    ///
    /// # Errors
    ///
    /// Returns the error of the store. Then the data is as it was, or it has no record.
    pub(super) async fn open(
        store: &Arc<dyn StateStore>,
        configured: &Configured,
    ) -> Result<(Self, bool), IndexError> {
        let data = configured.data();
        is_erased(&data).await;
        let mut record = Self::of(store.clone(), &configured.part, &data.owner)?;
        let stays = async {
            let old = record.read().await?;
            let (new, stays) = configured.record_from(old.as_deref());
            if !stays {
                if old.is_some() {
                    log::info!(
                        "The store has data of {} that its configuration did not make. It is emptied",
                        data.owner
                    );
                }
                record.goes().await?;
                store.erase_owner(&data).await?;
            }
            if !stays || old.as_deref() != Some(&new) {
                record.write(new).await?;
            }
            Ok(stays)
        };
        match stays.await {
            Ok(stays) => Ok((record, stays)),
            Err(error) => {
                record.is_given_up().await;
                Err(error)
            }
        }
    }

    /// Closes it after an error of the store, which says more than one of this.
    pub(super) async fn is_given_up(&mut self) {
        if let Err(error) = self.close().await {
            log::warn!(
                "The record of the data of {} did not close: {error}",
                self.component
            );
        }
    }

    /// The component goes on with its data, and has this configuration from now on. Says false,
    /// and changes nothing, when the data is not of this configuration. When somebody has decided
    /// that its settings keep the data (`is_decided`), only the inputs are compared.
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(super) async fn follows(
        &mut self,
        configured: &Configured,
        is_decided: bool,
    ) -> Result<bool, IndexError> {
        let old = self.read().await?;
        let new = match &old {
            Some(old) if configured.has_other_inputs(old) => None,
            Some(old) if is_decided => Some(configured.record_after(old)),
            Some(old) => configured.goes_on_from(old),
            None => is_decided.then(|| configured.record()),
        };
        let Some(new) = new else {
            return Ok(false);
        };
        if old.as_deref() != Some(&new) {
            self.write(new).await?;
        }
        Ok(true)
    }

    /// The data of the component has no record from now on, so it is no data of anybody.
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(crate) async fn goes(&mut self) -> Result<(), IndexError> {
        self.known = None;
        let key = key(&self.component);
        let (partition, index) = self.partition().await?;
        let remove = async { Ok(index.delete_element(&key).await?) };
        partition.run(remove).await.map_err(IndexError::other)
    }

    /// # Errors
    ///
    /// Returns the error of the store.
    pub(crate) async fn close(&mut self) -> Result<(), IndexError> {
        if let Some(opened) = &self.opened {
            opened.shutdown().await.map_err(IndexError::other)?;
        }
        self.opened = None;
        Ok(())
    }

    /// The record is gone and the data is erased. A partition that was there for this record
    /// alone goes too.
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(crate) async fn ends(&mut self) -> Result<(), IndexError> {
        self.close().await?;
        if self.is_alone {
            self.store.erase_owner(&self.place).await?;
        }
        Ok(())
    }
}

/// Whose data the clean-up erases now, in this process. A component can come back with the ID
/// of one that has left, and its store opens when the erase has ended.
static ERASED: std::sync::LazyLock<watch::Sender<BTreeMap<String, BTreeSet<ComponentId>>>> =
    std::sync::LazyLock::new(watch::Sender::default);

async fn is_erased(owner: &StorageOwner) {
    let mut erased = ERASED.subscribe();
    let is_over = |erased: &BTreeMap<String, BTreeSet<ComponentId>>| {
        let its = erased.get(&owner.scope);
        !its.is_some_and(|its| its.contains(&owner.owner))
    };
    // The sender is never dropped.
    drop(erased.wait_for(is_over).await);
}

/// While it lives, no store opens for the owner.
pub(crate) struct Erasing(StorageOwner);

impl Erasing {
    pub(crate) fn begins(owner: &StorageOwner) -> Self {
        ERASED.send_modify(|erased| {
            let its = erased.entry(owner.scope.clone()).or_default();
            its.insert(owner.owner.clone());
        });
        Self(owner.clone())
    }
}

impl Drop for Erasing {
    fn drop(&mut self) {
        ERASED.send_modify(|erased| {
            if let Some(its) = erased.get_mut(&self.0.scope) {
                its.remove(&self.0.owner);
            }
            erased.retain(|_, its| !its.is_empty());
        });
    }
}

#[cfg(test)]
pub(super) mod tests;
