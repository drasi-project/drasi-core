// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A store on disk that says which data DrasiLib gives to a component. A test puts a mark into
//! the data of a component, and the store looks for it at each opening. So a test sees what
//! the component could read, whatever DrasiLib did to the data before. The store can also
//! refuse a part of what it is asked for, or not answer. And it gives a partition to one
//! process at a time, as RocksDB does, also when a test has its processes in one.

// The unit tests include this file through `#[path]`, where nothing outside the module
// reaches it.
#![allow(unreachable_pub)]

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use drasi_contracts::contract::ComponentId;
use drasi_core::{
    graph::{
        BundleCleanup, IndexBundle, StateStore, StorageDurability, StorageOwner, StoreInventory,
    },
    interface::{IndexError, IndexSet, SessionControl},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue},
};
use tokio::sync::watch;

/// What the store does not do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    /// It takes no record of the data of a component.
    TakesNoRecord,
    /// It erases no data.
    ErasesNothing,
    /// It erases data, and takes no record from then on.
    TakesNoRecordAfterAnErase,
    /// It opens no data.
    OpensNoData,
    /// It refuses every call.
    IsDown,
    /// It gives no answer until it has another fault or none.
    GivesNoAnswer,
}

/// The partitions of a store that are open, each with the process that has it, and how often.
#[derive(Clone, Default)]
struct Locks(Arc<Mutex<BTreeMap<StorageOwner, (usize, usize)>>>);

/// An open partition, which is free for another process when this is dropped.
struct Locked {
    locks: Locks,
    partition: StorageOwner,
}

impl Locks {
    fn is_free(&self, partition: &StorageOwner, process: usize) -> Result<(), IndexError> {
        let locks = self.0.lock().expect("the open partitions");
        match locks.get(partition) {
            Some((other, _)) if *other != process => {
                let why = format!("another process has {partition:?} open");
                Err(IndexError::other(std::io::Error::other(why)))
            }
            _ => Ok(()),
        }
    }

    fn lock(&self, partition: StorageOwner, process: usize) -> Result<Locked, IndexError> {
        self.is_free(&partition, process)?;
        let mut locks = self.0.lock().expect("the open partitions");
        locks.entry(partition.clone()).or_insert((process, 0)).1 += 1;
        Ok(Locked {
            locks: self.clone(),
            partition,
        })
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let mut locks = self.locks.0.lock().expect("the open partitions");
        if let Some((_, times)) = locks.get_mut(&self.partition) {
            *times -= 1;
        }
        locks.retain(|_, (_, times)| *times > 0);
    }
}

/// The end of a bundle, which frees its partition.
struct Frees {
    cleanup: Arc<dyn BundleCleanup>,
    locked: Mutex<Option<Locked>>,
}

#[async_trait]
impl BundleCleanup for Frees {
    fn cancel(&self) {
        self.cleanup.cancel();
    }

    async fn shutdown(&self) -> Result<(), IndexError> {
        self.cleanup.shutdown().await?;
        self.locked.lock().expect("the lock").take();
        Ok(())
    }

    async fn quiesce(&self) -> Result<(), IndexError> {
        self.cleanup.quiesce().await
    }
}

pub struct MarkedStore {
    disk: Arc<dyn StateStore>,
    locks: Locks,
    /// The process that has this store.
    process: usize,
    fault: Arc<watch::Sender<Fault>>,
    /// The mark that was in the data of a component at each opening.
    found: Mutex<Vec<(ComponentId, Option<String>)>>,
}

fn refuses() -> IndexError {
    IndexError::other(std::io::Error::other("the disk is full"))
}

/// Whether the scope is that of the records, and not of the data of a component.
fn is_of_the_records(scope: &str) -> bool {
    scope.starts_with("made-with/")
}

fn mark() -> ElementReference {
    ElementReference::new("test", "mark")
}

async fn mark_in(bundle: &IndexBundle) -> Result<Option<String>, IndexError> {
    let set = bundle.indexes();
    set.session_control.begin().await?;
    let found = set.element_index.get_element(&mark()).await;
    set.session_control.rollback()?;
    Ok(found?.and_then(|element| match element.as_ref() {
        Element::Node { properties, .. } => match properties.get("text") {
            Some(ElementValue::String(text)) => Some(text.to_string()),
            _ => None,
        },
        Element::Relation { .. } => None,
    }))
}

async fn closed(bundle: IndexBundle) -> Result<(), IndexError> {
    match bundle.cleanup() {
        Some(cleanup) => cleanup.shutdown().await,
        None => Ok(()),
    }
}

impl MarkedStore {
    pub fn new(disk: Arc<dyn StateStore>) -> Arc<Self> {
        Arc::new(Self {
            disk,
            locks: Locks::default(),
            process: 0,
            fault: Arc::new(watch::Sender::new(Fault::None)),
            found: Mutex::default(),
        })
    }

    /// The same store in another process, with this number.
    pub fn in_process(&self, process: usize) -> Arc<Self> {
        Arc::new(Self {
            disk: self.disk.clone(),
            locks: self.locks.clone(),
            process,
            fault: self.fault.clone(),
            found: Mutex::default(),
        })
    }

    pub fn has(&self, fault: Fault) {
        self.fault.send_replace(fault);
    }

    /// The mark that was in the data of the component each time that DrasiLib opened it.
    pub fn found(&self, owner: &ComponentId) -> Vec<Option<String>> {
        let found = self.found.lock().expect("what was found");
        let its = found.iter().filter(|(id, _)| id == owner);
        its.map(|(_, mark)| mark.clone()).collect()
    }

    /// The partitions with data of the component.
    pub async fn partitions(&self, owner: &ComponentId) -> Result<Vec<StorageOwner>, IndexError> {
        let StoreInventory::Listed { owners, .. } = self.disk.inventory().await? else {
            return Err(IndexError::NotSupported);
        };
        let of_it = |it: &StorageOwner| it.owner == *owner && !is_of_the_records(&it.scope);
        Ok(owners.into_iter().filter(of_it).collect())
    }

    /// The mark in the data of the component now.
    pub async fn mark_of(&self, owner: &ComponentId) -> Result<Option<String>, IndexError> {
        let mut found = None;
        for its in self.partitions(owner).await? {
            let bundle = self.disk.create_indexes(&its.scope, owner).await?;
            found = found.or(mark_in(&bundle).await?);
            closed(bundle).await?;
        }
        Ok(found)
    }

    /// Puts this mark into the data of the component, which has data in the store.
    pub async fn marks(&self, owner: &ComponentId, text: &str) -> Result<(), IndexError> {
        let partitions = self.partitions(owner).await?;
        assert_eq!(
            partitions.len(),
            1,
            "{owner} has data in one place: {partitions:?}"
        );
        for its in partitions {
            let bundle = self.disk.create_indexes(&its.scope, owner).await?;
            let mut properties = ElementPropertyMap::new();
            properties.insert("text", ElementValue::String(text.into()));
            let element = Element::Node {
                metadata: ElementMetadata {
                    reference: mark(),
                    labels: Arc::from([]),
                    effective_from: 0,
                },
                properties,
            };
            let set = bundle.indexes();
            set.session_control.begin().await?;
            set.element_index.set_element(&element, &Vec::new()).await?;
            set.session_control.commit().await?;
            closed(bundle).await?;
        }
        Ok(())
    }

    fn refuses_for(&self, scope: &str) -> bool {
        match *self.fault.borrow() {
            Fault::IsDown => true,
            Fault::TakesNoRecord => is_of_the_records(scope),
            Fault::OpensNoData => !is_of_the_records(scope),
            _ => false,
        }
    }

    async fn answers(&self) {
        let mut fault = self.fault.subscribe();
        let answers = fault.wait_for(|fault| *fault != Fault::GivesNoAnswer);
        drop(answers.await.expect("the store is there"));
    }
}

/// The session of the records, which commits nothing while the store takes no record.
struct OfTheRecords {
    session: Arc<dyn SessionControl>,
    fault: Arc<watch::Sender<Fault>>,
}

#[async_trait]
impl SessionControl for OfTheRecords {
    async fn begin(&self) -> Result<(), IndexError> {
        self.session.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        if matches!(*self.fault.borrow(), Fault::TakesNoRecord | Fault::IsDown) {
            return Err(refuses());
        }
        self.session.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.session.rollback()
    }
}

#[async_trait]
impl StateStore for MarkedStore {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        self.answers().await;
        if self.refuses_for(scope) {
            return Err(refuses());
        }
        let partition = StorageOwner {
            scope: scope.to_owned(),
            owner: owner.clone(),
        };
        let locked = self.locks.lock(partition, self.process)?;
        let bundle = self.disk.create_indexes(scope, owner).await?;
        let cleanup = bundle.cleanup().cloned().expect("a store on disk");
        let bundle = bundle.with_cleanup(Arc::new(Frees {
            cleanup,
            locked: Mutex::new(Some(locked)),
        }));
        if !is_of_the_records(scope) {
            let mark = mark_in(&bundle).await?;
            let mut found = self.found.lock().expect("what was found");
            found.push((owner.clone(), mark));
            return Ok(bundle);
        }
        let set = bundle.indexes();
        let set = IndexSet {
            element_index: set.element_index.clone(),
            archive_index: set.archive_index.clone(),
            result_index: set.result_index.clone(),
            future_queue: set.future_queue.clone(),
            session_control: Arc::new(OfTheRecords {
                session: set.session_control.clone(),
                fault: self.fault.clone(),
            }),
        };
        let wrapped = IndexBundle::try_new(set, None, None, None, None);
        let wrapped = wrapped.map_err(IndexError::other)?;
        Ok(match bundle.cleanup() {
            Some(cleanup) => wrapped.with_cleanup(cleanup.clone()),
            None => wrapped,
        }
        .with_durability(self.durability()))
    }

    fn durability(&self) -> StorageDurability {
        self.disk.durability()
    }

    async fn inventory(&self) -> Result<StoreInventory, IndexError> {
        self.answers().await;
        if *self.fault.borrow() == Fault::IsDown {
            return Err(refuses());
        }
        self.disk.inventory().await
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        self.answers().await;
        if matches!(*self.fault.borrow(), Fault::ErasesNothing | Fault::IsDown) {
            return Err(refuses());
        }
        self.locks.is_free(owner, self.process)?;
        self.disk.erase_owner(owner).await?;
        self.fault.send_if_modified(|fault| {
            let ends = *fault == Fault::TakesNoRecordAfterAnErase;
            if ends {
                *fault = Fault::TakesNoRecord;
            }
            ends
        });
        Ok(())
    }
}
