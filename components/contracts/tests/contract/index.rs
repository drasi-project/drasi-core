// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component with an index store: each step is one session of the store.

use std::{
    future::Future,
    pin::pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::Poll,
};

use async_trait::async_trait;
use drasi_contracts::{
    contract::{prelude::*, testing::LoneComponent},
    sync::MutexExt,
};
use drasi_core_types::{interface::*, models::*};
use ordered_float::OrderedFloat;

/// Counts the changes in its index and in its state.
struct Counted {
    index: IndexHandle,
}

#[derive(Settings)]
struct NoSettings {}

#[component("example/counted")]
impl ContinuousModel for Counted {
    type Settings = NoSettings;

    fn build(_: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self {
            index: build.index()?,
        })
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(self.index.elements.set_joins(&[]).await?)
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        step.push("out", record.changes().to_vec())?;
        step.state().put("last", record.changes()[0].id()).await?;
        for change in record.changes() {
            let value = OrderedFloat(1.0);
            let results = &self.index.results;
            results.increment_value_count(0, value, 1).await?;
            match change.id() {
                "bad" => return Err(Error::permanent("a bad change")),
                "slow" => std::future::pending().await,
                _ => {}
            }
        }
        Ok(())
    }
}

/// An index store that holds one count, and records the calls.
#[derive(Default)]
struct Store {
    calls: Mutex<Vec<&'static str>>,
    /// The count, and what it was when the session began.
    count: Mutex<(isize, isize)>,
    fails_commit: AtomicBool,
}

impl Store {
    fn called(&self, call: &'static str) -> Result<(), IndexError> {
        self.calls.lock_recover().push(call);
        Ok(())
    }

    /// The calls since the last time, and the count.
    fn seen(&self) -> (Vec<&'static str>, isize) {
        let calls = std::mem::take(&mut *self.calls.lock_recover());
        (calls, self.count.lock_recover().0)
    }
}

#[async_trait]
impl SessionControl for Store {
    async fn begin(&self) -> Result<(), IndexError> {
        let mut count = self.count.lock_recover();
        count.1 = count.0;
        self.called("begin")
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.called("commit")?;
        match self.fails_commit.load(Ordering::SeqCst) {
            true => Err(IndexError::CorruptedData),
            false => Ok(()),
        }
    }

    fn rollback(&self) -> Result<(), IndexError> {
        let mut count = self.count.lock_recover();
        count.0 = count.1;
        self.called("rollback")
    }
}

#[async_trait]
impl ElementIndex for Store {
    async fn get_element(&self, _: &ElementReference) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn set_element(&self, _: &Element, _: &Vec<usize>) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn delete_element(&self, _: &ElementReference) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_element_by_ref(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_elements_by_inbound(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_elements_by_outbound(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.called("clear elements")
    }

    async fn set_joins(&self, _: &[IndexJoin]) -> Result<(), IndexError> {
        self.called("set joins")
    }
}

#[async_trait]
impl ElementArchiveIndex for Store {
    async fn get_element_as_at(
        &self,
        _: &ElementReference,
        _: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_element_versions(
        &self,
        _: &ElementReference,
        _: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.called("clear archive")
    }
}

#[async_trait]
impl LazySortedSetStore for Store {
    async fn get_next(
        &self,
        _: u64,
        _: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_value_count(&self, _: u64, _: OrderedFloat<f64>) -> Result<isize, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn increment_value_count(
        &self,
        _: u64,
        _: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        self.count.lock_recover().0 += delta;
        self.called("add")
    }
}

#[async_trait]
impl AccumulatorIndex for Store {
    async fn clear(&self) -> Result<(), IndexError> {
        self.count.lock_recover().0 = 0;
        self.called("clear results")
    }

    async fn get(
        &self,
        _: &ResultKey,
        _: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn set(
        &self,
        _: ResultKey,
        _: ResultOwner,
        _: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }
}

#[async_trait]
impl ResultSequenceCounter for Store {
    async fn apply_sequence(&self, _: u64, _: &str) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        Err(IndexError::NotSupported)
    }
}

impl ResultIndex for Store {}

#[async_trait]
impl FutureQueue for Store {
    async fn push(
        &self,
        _: PushType,
        _: usize,
        _: u64,
        _: &ElementReference,
        _: ElementTimestamp,
        _: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn remove(&self, _: usize, _: u64) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.called("clear delayed")
    }
}

fn counted() -> Result<(LoneComponent, Arc<Store>)> {
    let store = Arc::new(Store::default());
    let index = IndexHandle {
        elements: store.clone(),
        archive: Some(store.clone()),
        results: store.clone(),
        delayed: store.clone(),
    };
    let settings = serde_json::json!({});
    let graph = LoneComponent::with_index::<Counted>(settings, index, store.clone())?;
    Ok((graph, store))
}

fn order(id: &str) -> Change {
    Change::insert(Node::new("Order", id))
}

/// A change that a component passes on keeps the time that it came with, which is the
/// Graph Time of the test.
fn at_zero(change: Change) -> Change {
    change.at(SourceTime::default())
}

#[tokio::test]
async fn c6_the_index_is_committed_or_rolled_back_with_the_step() -> Result<()> {
    let (mut graph, store) = counted()?;
    // The joins are a setting: no session is open.
    graph.start().await?;
    assert_eq!(store.seen(), (vec!["set joins"], 0));

    graph.step("in", vec![order("1"), order("2")]).await?;
    assert_eq!(store.seen(), (vec!["begin", "add", "add", "commit"], 2));

    let undone = (vec!["begin", "add", "rollback"], 2);
    let error = graph.step("in", order("bad")).await.unwrap_err();
    assert_eq!(error.to_string(), "a bad change");
    assert_eq!(store.seen(), undone);
    graph.start().await?;
    store.seen();
    {
        let mut step = pin!(graph.step("in", order("slow")));
        std::future::poll_fn(|context| {
            assert!(step.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
    }
    assert_eq!(store.seen(), undone);

    // Only the first step sent and stored something.
    assert_eq!(
        graph.side().sent("out"),
        [order("1"), order("2")].map(at_zero)
    );
    assert_eq!(graph.state().get("last").await?, Some("1".to_owned()));
    Ok(())
}

/// The last example of section 2 of the page.
#[tokio::test]
async fn a_component_is_tested_alone_with_an_index() -> Result<()> {
    use serde_json::json;
    let order = |id: &str, total: i64| Change::insert(Node::new("Order", id).set("total", total));
    let store = Arc::new(Store::default());
    let index = IndexHandle {
        elements: store.clone(),
        archive: Some(store.clone()),
        results: store.clone(),
        delayed: store.clone(),
    };
    let session = store.clone();

    let mut query = LoneComponent::with_index::<Counted>(json!({}), index, session)?; // an IndexHandle and its SessionControl
    query.start().await?; // `initialize` and `start`

    query.step("in", order("1", 250)).await?; // one live record
    query.load("in", order("2", 20)).await?; // starting data: it builds the state, and sends nothing
    query.advance(Duration::ZERO).await?; // brings each notice that is due

    query
        .side()
        .set_input_schema("big-orders", [Schema::row("BigOrder")]);
    let record = query.record("big-orders", Change::delete("1"));
    assert_eq!(record.row_label(), Some("BigOrder"));
    assert_eq!(query.side().sent("out"), [at_zero(order("1", 250))]);
    Ok(())
}

#[tokio::test]
async fn c6_the_side_takes_nothing_when_the_commit_fails() -> Result<()> {
    let (mut graph, store) = counted()?;
    graph.start().await?;
    store.seen();
    store.fails_commit.store(true, Ordering::SeqCst);
    assert!(graph.step("in", order("1")).await.is_err());
    let calls = vec!["begin", "add", "commit", "rollback"];
    assert_eq!(store.seen(), (calls, 0));
    assert_eq!(graph.side().sent("out"), []);
    assert_eq!(graph.state().get::<String>("last").await?, None);
    Ok(())
}

#[tokio::test]
async fn b7_a_component_that_begins_again_has_an_empty_index() -> Result<()> {
    let (mut graph, store) = counted()?;
    graph.start().await?;
    graph.step("in", order("1")).await?;
    store.seen();
    graph.begin_again(serde_json::json!({})).await?;
    let (calls, count) = store.seen();
    assert_eq!(
        (calls.first(), calls.last()),
        (Some(&"begin"), Some(&"commit"))
    );
    assert_eq!((calls.len(), count), (6, 0));
    assert_eq!(graph.state().get::<String>("last").await?, None);
    Ok(())
}

#[test]
fn a_component_without_an_index_store_is_told_so() {
    let error = LoneComponent::of::<Counted>(serde_json::json!({})).err();
    let error = error.map(|error| error.to_string());
    let expected = "the component needs an index store (`Need::IndexStore`): give one with \
                    `LoneComponent::with_index`";
    assert_eq!(error.as_deref(), Some(expected));
}

#[derive(Settings)]
struct History {}

#[component("example/history")]
impl Reaction for History {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.needs(Need::Archive);
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn k4_c7_a_component_that_needs_an_archive_gets_no_store_without_one() {
    let store = Arc::new(Store::default());
    let build = |archive| {
        let index = IndexHandle {
            elements: store.clone(),
            archive,
            results: store.clone(),
            delayed: store.clone(),
        };
        LoneComponent::with_index::<History>(serde_json::json!({}), index, store.clone())
    };
    let refused = build(None).err().expect("a store without an archive");
    let why = "the component needs an index store with an archive (`Need::Archive`)";
    assert_eq!(refused.to_string(), why);
    assert!(build(Some(store.clone())).is_ok());
}
