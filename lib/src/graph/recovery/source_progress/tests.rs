// Copyright 2026 The Drasi Authors.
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

use super::*;
use async_trait::async_trait;

struct External(Arc<QuerySourceProgress>);

impl SourceProgressProvider for External {
    fn graph_id(&self) -> &str {
        self.0.graph_id()
    }
    fn component_id(&self) -> &ComponentId {
        self.0.component_id()
    }
    fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        Ok(self.0.snapshot())
    }
    fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.0.subscribe()))
    }
}

fn owner() -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new("graph", crate::test_fixtures::component_id(46)).unwrap())
}

#[test]
fn committed_publication_claims_the_actual_reader_exclusively() -> anyhow::Result<()> {
    let reader = owner();
    let publication = CommittedProgressPublication::for_reader(reader.clone())?;
    assert!(Arc::ptr_eq(&reader, &publication.reader()));
    assert!(CommittedProgressPublication::for_reader(reader.clone()).is_err());
    assert!(reader.claim_volatile_writer(&Arc::new(())).is_err());
    drop(publication);
    let replacement = CommittedProgressPublication::for_reader(reader.clone())?;
    assert!(Arc::ptr_eq(&reader, &replacement.reader()));
    Ok(())
}

#[test]
fn committed_progress_suspension_preserves_state_and_fences_old_generations() -> anyhow::Result<()>
{
    let reader = owner();
    let publication = CommittedProgressPublication::for_reader(reader.clone())?;
    let generation = publication.generation()?;
    let mut snapshot = SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        bootstrap_complete: true,
        reset_generation: 11,
        ..Default::default()
    };
    snapshot.checkpoints.insert(
        SourceProgressKey::Source(crate::test_fixtures::component_id(77)),
        SourceCheckpoint::new(7, None),
    );
    reader.publish(snapshot.clone());
    publication.suspend(generation)?;
    let suspended = reader.snapshot();
    assert!(!suspended.ready && !suspended.admitting);
    assert!(suspended.recovered && suspended.bootstrap_complete);
    assert_eq!(suspended.checkpoints, snapshot.checkpoints);
    assert_eq!(suspended.reset_generation, snapshot.reset_generation);
    assert!(suspended.failure.is_none());

    publication.fail(generation, None);
    publication.suspend(generation)?;
    assert!(reader.snapshot().failure.is_some());

    publication.reset_after_close()?;
    reader.publish(snapshot);
    publication.suspend(generation)?;
    assert!(reader.snapshot().ready && reader.snapshot().admitting);
    Ok(())
}

#[test]
fn completed_close_retains_only_durable_progress_without_readiness() -> anyhow::Result<()> {
    for persistent in [false, true] {
        let reader = owner();
        let publication = CommittedProgressPublication::for_reader(reader.clone())?;
        let generation = publication.generation()?;
        let mut snapshot = SourceProgressSnapshot {
            ready: true,
            admitting: true,
            recovered: true,
            bootstrap_complete: true,
            persistent,
            reset_generation: 11,
            ..Default::default()
        };
        snapshot.checkpoints.insert(
            SourceProgressKey::Source(crate::test_fixtures::component_id(77)),
            SourceCheckpoint::new(7, None),
        );
        reader.publish(snapshot.clone());
        publication.reset_after_close()?;

        let stopped = reader.snapshot();
        assert!(!stopped.ready && !stopped.admitting && !stopped.recovered);
        assert!(stopped.failure.is_none());
        assert_eq!(stopped.persistent, persistent);
        if persistent {
            assert_eq!(stopped.checkpoints, snapshot.checkpoints);
            assert_eq!(stopped.reset_generation, snapshot.reset_generation);
            assert!(stopped.bootstrap_complete);
        } else {
            assert!(stopped.checkpoints.is_empty());
            assert_eq!(stopped.reset_generation, 0);
            assert!(!stopped.bootstrap_complete);
        }
        assert_ne!(publication.generation()?, generation);
        publication.fail(generation, None);
        assert!(reader.snapshot().failure.is_none());
    }
    Ok(())
}

#[test]
fn committed_publication_cannot_adopt_an_existing_writer_or_recovered_state() -> anyhow::Result<()>
{
    let reader = owner();
    let identity = Arc::new(());
    reader.claim_volatile_writer(&identity)?;
    assert!(CommittedProgressPublication::for_reader(reader.clone()).is_err());
    reader.release_volatile_writer(&identity)?;
    assert!(CommittedProgressPublication::for_reader(reader).is_err());
    let reader = owner();
    reader.publish(SourceProgressSnapshot {
        recovered: true,
        ..Default::default()
    });
    assert!(CommittedProgressPublication::for_reader(reader).is_err());
    Ok(())
}

#[test]
fn graph_replacement_reclaims_released_initialized_progress() -> anyhow::Result<()> {
    let reader = owner();
    let publication = CommittedProgressPublication::for_reader(reader.clone())?;
    reader.publish(SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        bootstrap_complete: true,
        ..Default::default()
    });
    reader.fail();
    assert!(
        CommittedProgressPublication::for_replacement_reader(reader.clone()).is_err(),
        "the old generation still owns publication"
    );
    drop(publication);
    let replacement = CommittedProgressPublication::for_replacement_reader(reader.clone())?;
    assert!(!reader.snapshot().ready);
    assert!(!reader.snapshot().admitting);
    assert!(reader.snapshot().recovered);
    assert!(reader.snapshot().failure.is_none());
    drop(replacement);
    assert!(
        CommittedProgressPublication::for_reader(reader).is_err(),
        "configured construction cannot adopt initialized progress"
    );
    Ok(())
}

#[test]
fn progress_reader_never_promotes_names_or_external_reads_to_local_ownership() {
    let owner = owner();
    let local = SourceProgressReader::from(owner.clone());
    let external = SourceProgressReader::External(Arc::new(External(owner.clone())));
    assert_eq!(local.graph_id(), external.graph_id());
    assert_eq!(local.component_id(), external.component_id());
    assert!(Arc::ptr_eq(&owner, &local.local_owner().unwrap()));
    assert!(local.same_owner(&local.clone()));
    assert!(external.same_owner(&external.clone()));
    assert!(external.local_owner().is_none());
    assert!(!local.same_owner(&external));
    assert!(!external.same_owner(&local));
    assert!(
        !external.same_owner(&SourceProgressReader::External(Arc::new(External(
            owner.clone()
        ))))
    );
    assert!(!local.same_owner(&SourceProgressReader::from(Arc::new(
        QuerySourceProgress::new(owner.graph_id(), owner.component_id().clone()).unwrap()
    ))));
    assert!(local.read_only().same_owner(&local.clone().read_only()));
    assert!(external
        .read_only()
        .same_owner(&external.clone().read_only()));
    assert!(!local.read_only().same_owner(&external.read_only()));
    assert!(!local.read_only().same_owner(
        &SourceProgressReader::from(Arc::new(
            QuerySourceProgress::new(owner.graph_id(), owner.component_id().clone()).unwrap()
        ))
        .read_only()
    ));
    let projected = SourceProgressReader::External(Arc::new(local.read_only()));
    assert!(projected.local_owner().is_none());
    assert!(!projected.same_owner(&local));
}

#[tokio::test(flavor = "current_thread")]
async fn progress_reader_preserves_complete_state_and_independent_subscriptions() {
    let owner = owner();
    for reader in [
        SourceProgressReader::from(owner.clone()),
        SourceProgressReader::External(Arc::new(External(owner.clone()))),
    ] {
        owner.pending();
        let mut left = reader.subscribe().unwrap();
        let view = reader.read_only();
        let mut right = view.subscribe().unwrap();
        left.snapshot().unwrap();
        right.snapshot().unwrap();
        owner.publish(SourceProgressSnapshot {
            ready: true,
            admitting: true,
            recovered: true,
            bootstrap_complete: true,
            persistent: true,
            reset_generation: 7,
            reread_generation: 0,
            history_unheld: false,
            checkpoints: BTreeMap::from([
                (
                    SourceProgressKey::Source(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d",
                        )
                        .expect("fixture UUID"),
                    ),
                    SourceCheckpoint::new(0, Some(bytes::Bytes::new())),
                ),
                (
                    SourceProgressKey::Stream(StreamId::try_new("source").unwrap()),
                    SourceCheckpoint::new(42, None),
                ),
            ]),
            transport_sequences: BTreeMap::from([(StreamId::try_new("source/out").unwrap(), 91)]),
            failure: None,
        });
        left.changed().await.unwrap();
        let snapshot = left.snapshot().unwrap();
        assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
        assert!(Arc::ptr_eq(&snapshot, &view.snapshot().unwrap()));
        assert!(Arc::ptr_eq(&snapshot, &view.wait_ready().await.unwrap()));
        assert!(Arc::ptr_eq(
            &snapshot,
            &view.wait_recovered().await.unwrap()
        ));
        assert!(Arc::ptr_eq(&snapshot, &reader.wait_ready().await.unwrap()));
        assert!(Arc::ptr_eq(
            &snapshot,
            &reader.wait_recovered().await.unwrap()
        ));
        assert!(snapshot.admitting && snapshot.bootstrap_complete && snapshot.persistent);
        assert_eq!(snapshot.reset_generation, 7);
        assert_eq!(snapshot.checkpoints.len(), 2);
        assert_eq!(
            snapshot.checkpoints[&SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID")
            )],
            SourceCheckpoint::new(0, Some(bytes::Bytes::new()))
        );
        assert_eq!(
            snapshot.transport_sequences[&StreamId::try_new("source/out").unwrap()],
            91
        );
        right.changed().await.unwrap();
        assert!(Arc::ptr_eq(&snapshot, &right.snapshot().unwrap()));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn progress_reader_cancelled_waits_do_not_consume_updates_or_hide_fencing() {
    let owner = owner();
    for reader in [
        SourceProgressReader::from(owner.clone()),
        SourceProgressReader::External(Arc::new(External(owner.clone()))),
    ] {
        owner.pending();
        let mut ready = Box::pin(reader.wait_ready());
        assert!(futures::poll!(&mut ready).is_pending());
        drop(ready);
        let mut updates = reader.subscribe().unwrap();
        updates.snapshot().unwrap();
        let mut changed = Box::pin(updates.changed());
        assert!(futures::poll!(&mut changed).is_pending());
        drop(changed);
        owner.publish(SourceProgressSnapshot {
            recovered: true,
            ..Default::default()
        });
        updates.changed().await.unwrap();
        assert!(updates.snapshot().unwrap().recovered);
        assert!(reader.wait_recovered().await.unwrap().recovered);
        let mut ready = Box::pin(reader.wait_ready());
        assert!(futures::poll!(&mut ready).is_pending());
        owner.fail();
        assert!(ready.await.unwrap_err().to_string().contains("fenced"));
        assert!(reader.wait_recovered().await.is_err());
    }
}

struct Unavailable {
    owner: Arc<QuerySourceProgress>,
    subscribe: bool,
    changed: bool,
}

impl SourceProgressProvider for Unavailable {
    fn graph_id(&self) -> &str {
        self.owner.graph_id()
    }
    fn component_id(&self) -> &ComponentId {
        self.owner.component_id()
    }
    fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        Err(std::io::Error::other("revoked progress").into())
    }
    fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
        if !self.subscribe {
            return Err(std::io::Error::other("revoked subscription").into());
        }
        Ok(Box::new(UnavailableUpdates(self.changed)))
    }
}

struct UnavailableUpdates(bool);

#[async_trait]
impl SourceProgressUpdates for UnavailableUpdates {
    fn snapshot(&mut self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        if self.0 {
            Ok(Arc::new(SourceProgressSnapshot::default()))
        } else {
            Err(std::io::Error::other("revoked snapshot").into())
        }
    }
    async fn changed(&mut self) -> anyhow::Result<()> {
        Err(std::io::Error::other("revoked wait").into())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn progress_reader_propagates_read_subscription_and_wait_errors() {
    for (subscribe, changed, message) in [
        (false, false, "revoked subscription"),
        (true, false, "revoked snapshot"),
        (true, true, "revoked wait"),
    ] {
        let reader = SourceProgressReader::External(Arc::new(Unavailable {
            owner: owner(),
            subscribe,
            changed,
        }));
        let error = reader.snapshot().unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().to_string(),
            "revoked progress"
        );
        let view = reader.read_only();
        assert_eq!(
            view.snapshot()
                .unwrap_err()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .to_string(),
            "revoked progress"
        );
        for error in [
            reader.wait_ready().await.unwrap_err(),
            reader.wait_recovered().await.unwrap_err(),
            view.wait_ready().await.unwrap_err(),
            view.wait_recovered().await.unwrap_err(),
        ] {
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().to_string(),
                message
            );
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn progress_subscription_reports_owner_closure_after_last_observation() {
    let (sender, receiver) = watch::channel(Arc::new(SourceProgressSnapshot::default()));
    let mut updates: Box<dyn SourceProgressUpdates> = Box::new(receiver);
    sender.send_replace(Arc::new(SourceProgressSnapshot {
        recovered: true,
        ..Default::default()
    }));
    drop(sender);
    updates.changed().await.unwrap();
    assert!(updates.snapshot().unwrap().recovered);
    let error = updates.changed().await.unwrap_err();
    assert!(error.downcast_ref::<watch::error::RecvError>().is_some());
}

#[test]
fn ranked_admission_is_fenced_until_all_resume_preparation_completes() {
    let progress =
        QuerySourceProgress::new("graph", crate::test_fixtures::component_id(46)).unwrap();
    progress.publish(SourceProgressSnapshot {
        recovered: true,
        reset_generation: 4,
        ..Default::default()
    });
    assert!(!progress.snapshot().admitting);
    progress.admit();
    assert!(progress.snapshot().admitting);
    assert!(
        !progress.snapshot().ready,
        "admission must not bypass bootstrap"
    );
    progress.pending();
    assert!(!progress.snapshot().admitting);
    progress.publish(SourceProgressSnapshot {
        recovered: true,
        reset_generation: 5,
        ..Default::default()
    });
    assert!(!progress.snapshot().admitting);
    progress.admit();
    progress.fail();
    assert!(!progress.snapshot().admitting);
    assert!(progress.snapshot().failure.is_some());
}
