// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::time::Duration;

use drasi_contracts::configuration_change::publication::CHANGE_LABEL;

use super::*;
use crate::graph::{PipeCapability, PipeRequirements};
use crate::management::{
    configuration_change, memory::MemoryConfigStore, ConfigurationStore, DesiredInstance,
};

const INSTANCE: &str = "instance";
const GRAPH: &str = "graph";

/// A memory store's session holding `revisions` changes, and the committed
/// configuration the owner adopts.
async fn journal(
    revisions: usize,
    durable: bool,
) -> (ConfigurationJournal, watch::Sender<CommittedConfiguration>) {
    let session = MemoryConfigStore::default().open(INSTANCE).await.unwrap();
    let committed = watch::channel(session.load().await.unwrap()).0;
    let journal = ConfigurationJournal::new(session, committed.subscribe(), durable);
    commit(&journal, &committed, revisions).await;
    (journal, committed)
}

/// Commits `count` more changes, each toggling a graph-wide requirement,
/// and adopts the last.
async fn commit(
    journal: &ConfigurationJournal,
    committed: &watch::Sender<CommittedConfiguration>,
    count: usize,
) {
    let mut required = DesiredInstance::default();
    required.topology.requirements = PipeRequirements::new([PipeCapability::Backpressure]);
    let required = required.normalized().unwrap();
    for _ in 0..count {
        let current = journal.store.load().await.unwrap();
        let desired = if current.desired == required {
            DesiredInstance::default()
        } else {
            required.clone()
        };
        let request = format!("request-{}", current.revision + 1);
        let change = configuration_change(&current, &desired, &request, &[], Vec::new()).unwrap();
        journal
            .store
            .commit(current.revision, &request, &desired, None, change.as_ref())
            .await
            .unwrap();
    }
    committed.send_replace(journal.store.load().await.unwrap());
}

fn source(journal: &ConfigurationJournal) -> ConfigurationChangesSource {
    let id = ComponentId::from_uuid(uuid::Uuid::from_u128(7));
    let stream = StreamId::try_new(format!("{id}/out")).unwrap();
    ConfigurationChangesSource::new(journal.clone(), INSTANCE, GRAPH, id, stream).unwrap()
}

/// A source started as the graph starts it, with the incarnation the graph
/// assigns its output.
async fn started(journal: &ConfigurationJournal) -> ConfigurationChangesSource {
    let mut source = source(journal);
    source
        .start(&crate::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    source
}

/// The revision `envelope` publishes: its sequence, its position, its
/// producer progress and its change node all agree.
fn revision(envelope: &ChangeEnvelope, producer: &GraphProducerIdentity) -> u64 {
    let sequence = envelope.system().sequence();
    let progress = GraphProducerProgress::from_envelope(envelope)
        .unwrap()
        .unwrap();
    assert_eq!(progress.identity(), producer);
    assert_eq!(progress.sequence(), sequence);
    assert_eq!(
        envelope.system().source_position().unwrap().as_ref(),
        sequence.to_be_bytes()
    );
    let changes = GraphChangeCodec::decode_changes(envelope).unwrap();
    let drasi_core::models::SourceChange::Insert { element } = &changes[0] else {
        panic!("a change set starts with its change's node");
    };
    assert_eq!(&*element.metadata().labels[0], CHANGE_LABEL);
    assert_eq!(
        element.metadata().reference.element_id.as_ref(),
        format!("change:{sequence}")
    );
    sequence
}

#[tokio::test]
async fn each_committed_revision_is_published_once_in_order() {
    let (journal, committed) = journal(2, false).await;
    let mut source = started(&journal).await;
    let producer = source.output.producer().unwrap();
    assert_eq!(source.begin(), 2);
    commit(&journal, &committed, 2).await;
    let mut published = Vec::new();
    for _ in 0..2 {
        let output = source.next().await.unwrap().unwrap();
        assert_eq!(output.port.as_str(), "out");
        published.push(revision(&output.envelope, &producer));
    }
    assert_eq!(published, vec![3, 4]);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), source.next())
            .await
            .is_err(),
        "nothing more is committed"
    );
    commit(&journal, &committed, 1).await;
    let output = source.next().await.unwrap().unwrap();
    assert_eq!(revision(&output.envelope, &producer), 5);
}

#[tokio::test]
async fn a_reader_starts_from_the_state_at_a_revision_or_the_journal_after_one() {
    let (journal, committed) = journal(3, false).await;
    let mut source = self::source(&journal);
    let output = source.output.clone();
    // The output of a memory journal has no incarnation until the graph
    // assigns one at start, so a subscriber cannot take its starting state
    // before then.
    let refused = output.snapshot().await.unwrap_err();
    assert!(refused.to_string().contains("no incarnation"), "{refused}");
    source
        .start(&crate::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    let producer = output.producer().unwrap();
    let snapshot = output.snapshot().await.unwrap();
    assert_eq!(snapshot.cursor().sequence(), 3);
    let labels: std::collections::BTreeSet<String> = snapshot
        .records()
        .values()
        .map(|record| {
            let element = GraphChangeCodec::decode_element(record).unwrap();
            element.metadata().labels[0].to_string()
        })
        .collect();
    assert_eq!(
        labels,
        ["Graph", "Instance"].map(String::from).into(),
        "the starting state is the configuration, without change nodes"
    );
    commit(&journal, &committed, 1).await;
    assert_eq!(
        source.begin(),
        3,
        "the live changes follow the starting state"
    );
    let live = source.next().await.unwrap().unwrap();
    assert_eq!(revision(&live.envelope, &producer), 4);

    let head = output.committed_head().await.unwrap();
    assert_eq!(head.sequence(), 4);
    let replay = output.replay_after(&head.at_sequence(1)).await.unwrap();
    let replayed: Vec<_> = replay
        .envelopes()
        .iter()
        .map(|envelope| revision(envelope, &producer))
        .collect();
    assert_eq!(replayed, vec![2, 3, 4]);
    assert!(output
        .replay_after(&head)
        .await
        .unwrap()
        .envelopes()
        .is_empty());
    assert!(matches!(
        output.replay_after(&head.at_sequence(9)).await,
        Err(OutputReadError::Gap { requested: 9, .. })
    ));
}

/// A durable store keeps the revisions and, beside them, the incarnation the
/// graph assigned the output at its first start: a source built again after a
/// restart keeps it and replays from a subscriber's revision. A store that lost
/// its journal gives the output a new one; a memory store's source starts a
/// new one with each object.
#[tokio::test]
async fn a_restarted_source_replays_from_a_revision_of_a_durable_journal() {
    let (durable, _committed) = journal(3, true).await;
    let first = started(&durable).await.output.clone();
    let reader = first.committed_head().await.unwrap().at_sequence(1);
    let kept = first.producer().unwrap();
    assert_eq!(
        durable.store.journal_incarnation().await.unwrap(),
        Some(kept.incarnation())
    );
    let restarted = started(&durable).await.output.clone();
    let replay = restarted.replay_after(&reader).await.unwrap();
    let producer = restarted.producer().unwrap();
    assert_eq!(producer, kept, "the restarted source keeps its incarnation");
    let replayed: Vec<_> = replay
        .envelopes()
        .iter()
        .map(|envelope| revision(envelope, &producer))
        .collect();
    assert_eq!(replayed, vec![2, 3]);
    let (lost, _committed) = journal(3, true).await;
    assert!(
        started(&lost)
            .await
            .output
            .producer()
            .unwrap()
            .incarnation()
            > kept.incarnation(),
        "a store that lost the journal gives its output a new incarnation"
    );

    let (volatile, _committed) = journal(3, false).await;
    let reader = started(&volatile)
        .await
        .output
        .committed_head()
        .await
        .unwrap()
        .at_sequence(1);
    assert!(matches!(
        started(&volatile).await.output.replay_after(&reader).await,
        Err(OutputReadError::EpochChanged { .. })
    ));
}

#[tokio::test]
async fn history_the_journal_no_longer_holds_is_a_gap() {
    let retention = crate::management::memory::MEMORY_JOURNAL_RETENTION.get();
    let (journal, _committed) = journal(retention + 1, false).await;
    let output = started(&journal).await.output.clone();
    let head = output.committed_head().await.unwrap();
    assert!(matches!(
        output.replay_after(&head.at_sequence(0)).await,
        Err(OutputReadError::Gap { requested: 0, .. })
    ));
    assert_eq!(
        output
            .replay_after(&head.at_sequence(1))
            .await
            .unwrap()
            .envelopes()
            .len(),
        retention
    );
}

#[tokio::test]
async fn the_source_and_its_factory_claim_what_its_journal_keeps() {
    use crate::graph::{ComponentFactory, DeclareContext};
    use drasi_contracts::{Capability, Claim, IdentityGrade, KindSites, Site};
    let factory = ConfigurationChangesSourceFactory::default();
    let lists = factory.kind_capabilities();
    for durable in [false, true] {
        let (journal, _committed) = journal(0, durable).await;
        let built = source(&journal);
        let sites = KindSites::of(&built.descriptor).with_slots(["journal"]);
        lists.validate(&sites).unwrap();
        let specification = factory
            .specification_from_config(
                built.descriptor.id().clone(),
                ConfigurationValue::Literal(serde_json::json!({"stream": "s/out"})),
            )
            .unwrap();
        let bound = std::collections::BTreeMap::from([(
            "journal".to_owned(),
            journal.clone().resource().claims().to_vec(),
        )]);
        let declared = factory
            .declare(&DeclareContext {
                specification: &specification,
                component_name: None,
                configuration: &Default::default(),
                unresolved: &[],
                inputs: &[],
                bound: &bound,
            })
            .unwrap();
        assert_eq!(declared.claims(), built.claims(), "durable {durable}");
        lists.admits(&declared.claims(), &sites).unwrap();
        let claims = declared.claims();
        let out = PortId::try_new(OUTPUT).unwrap();
        assert!(claims.provides(Capability::StartingState, &Site::Output(out.clone())));
        assert_eq!(
            claims.output_identity(&out),
            Some(if durable {
                IdentityGrade::Durable
            } else {
                IdentityGrade::Volatile
            })
        );
        assert_eq!(
            claims
                .provides
                .contains(&Claim::component(Capability::Persistence)),
            durable
        );
    }
}
