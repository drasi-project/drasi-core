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

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use super::*;

fn id(value: &str) -> ComponentId {
    let value = match value {
        "source" => 1,
        "reaction" => 2,
        "middle" => 3,
        "downstream" => 4,
        "z" => 5,
        "a" => 6,
        "missing" => 7,
        "other-source" => 8,
        "other-reaction" => 9,
        "target" => 10,
        "retained" => 11,
        "other" => 12,
        "unknown" => 13,
        "component" => 14,
        "first" => 15,
        "second" => 16,
        "upstream" => 17,
        "unrelated" => 18,
        "up-a" => 19,
        "up-z" => 20,
        "down-a" => 21,
        "down-z" => 22,
        other => panic!("missing explicit fixture component ID for {other}"),
    };
    crate::test_fixtures::component_id(value)
}

fn attach(
    plane: &Arc<ControlPlane>,
    name: &str,
) -> (ComponentControl, mpsc::Receiver<PeerMessage>) {
    plane
        .attach(id(name), ComponentGeneration(1))
        .expect("attach component")
}

fn connect(plane: &ControlPlane, pairs: &[(&str, &str)]) {
    plane
        .set_connections(
            pairs
                .iter()
                .map(|(upstream, downstream)| (id(upstream), id(downstream))),
        )
        .expect("connect components");
}

#[test]
fn graph_status_survives_saturated_custom_queues_and_coalesces_per_peer() {
    let plane = ControlPlane::new(1).unwrap();
    let (source, _) = attach(&plane, "source");
    let (first, mut first_queue) = attach(&plane, "first");
    let (second, mut second_queue) = attach(&plane, "second");
    connect(&plane, &[("source", "first"), ("source", "second")]);
    source
        .notify_downstream(ControlNotification::Custom {
            kind: "occupied".into(),
            payload: Value::Null,
        })
        .unwrap();
    for sequence in 0..128 {
        source
            .publish_status(
                ControlDirection::Downstream,
                ControlNotification::Unavailable {
                    reason: format!("failure {sequence}"),
                },
            )
            .unwrap();
    }
    assert_eq!(plane.state.lock().unwrap().pending_status.len(), 2);
    for peer in [&first, &second] {
        let message = plane
            .take_status(peer.id(), peer.generation())
            .unwrap()
            .unwrap();
        assert_eq!(
            message.notification,
            ControlNotification::Unavailable {
                reason: "failure 127".into()
            }
        );
        plane.validate_delivery(&message).unwrap();
    }
    assert!(matches!(
        first_queue.try_recv().unwrap().notification,
        ControlNotification::Custom { .. }
    ));
    assert!(matches!(
        second_queue.try_recv().unwrap().notification,
        ControlNotification::Custom { .. }
    ));
    assert!(plane.state.lock().unwrap().pending_status.is_empty());
}

#[test]
fn graph_readiness_revocation_does_not_wait_for_a_full_peer_queue_and_rebind_discards_stale_status()
{
    let plane = ControlPlane::new(1).unwrap();
    let (source, _queued) = attach(&plane, "source");
    let (reaction, _) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    reaction.ready().unwrap();
    assert!(plane.downstream_ready(source.id()));
    reaction.publish_not_ready().unwrap();
    assert!(!plane.downstream_ready(source.id()));
    assert_eq!(plane.state.lock().unwrap().pending_status.len(), 1);
    plane
        .sync_connections(
            [(id("source"), id("reaction"))],
            [(id("source"), id("reaction"))],
        )
        .unwrap();
    assert!(plane
        .take_status(source.id(), source.generation())
        .unwrap()
        .is_none());
    reaction.publish_not_ready().unwrap();
    plane.remove(source.id(), source.generation()).unwrap();
    assert!(plane.state.lock().unwrap().pending_status.is_empty());
}

#[test]
fn invalid_capacities_are_rejected_not_repaired() {
    for capacity in [0, usize::MAX] {
        assert!(matches!(
            ControlPlane::new(capacity),
            Err(ControlError::InvalidCapacity { capacity: actual }) if actual == capacity
        ));
    }
}

#[test]
fn sender_reuses_current_attachment_without_resetting_readiness_or_inbox() {
    let plane = ControlPlane::new(2).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, _reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    reaction.ready().expect("publish readiness");
    let changes = plane.subscribe();

    let sender = plane
        .as_ref()
        .sender(reaction.id(), reaction.generation())
        .expect("sender is available before realization");
    assert_eq!(sender.id(), reaction.id());
    assert_eq!(sender.generation(), reaction.generation());
    assert!(Arc::ptr_eq(&sender.attachment, &reaction.attachment));
    assert!(!changes.has_changed().expect("lookup does not mutate state"));
    assert!(plane.downstream_ready(source.id()));
    plane
        .validate_delivery(&source_rx.try_recv().expect("original readiness message"))
        .expect("lookup preserves queued bindings");

    sender.not_ready().expect("retrieved sender can publish");
    assert!(!plane.downstream_ready(source.id()));
    assert!(changes
        .has_changed()
        .expect("readiness wakes the controller"));
    reaction.ready().expect("original handle is still valid");
    assert!(plane.downstream_ready(source.id()));
    for expected in [ControlNotification::NotReady, ControlNotification::Ready] {
        let message = source_rx.try_recv().expect("same inbox");
        assert_eq!(message.notification, expected);
        plane.validate_delivery(&message).expect("same attachment");
    }
}

#[test]
fn sender_rejects_missing_and_stale_generations_and_retains_attachment_fencing() {
    let plane = ControlPlane::new(1).expect("create plane");
    assert!(matches!(
        plane.sender(&id("source"), ComponentGeneration(1)),
        Err(ControlError::StaleComponent { .. })
    ));
    let (source, _source_rx) = attach(&plane, "source");
    let old = plane
        .sender(source.id(), source.generation())
        .expect("current sender");
    let (_, _replacement_rx) = plane
        .attach(id("source"), ComponentGeneration(2))
        .expect("replace component");
    for generation in [ComponentGeneration(1), ComponentGeneration(3)] {
        assert!(matches!(
            plane.sender(&id("source"), generation),
            Err(ControlError::StaleComponent { generation: rejected, .. })
                if rejected == generation
        ));
    }
    assert!(matches!(
        old.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
    let replacement = plane
        .sender(&id("source"), ComponentGeneration(2))
        .expect("replacement sender");
    replacement
        .ready()
        .expect("current sender works without realization");

    let (_, _rebound_rx) = plane
        .attach(id("source"), ComponentGeneration(2))
        .expect("same-generation reattach");
    assert!(matches!(
        replacement.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
    let rebound = plane
        .sender(&id("source"), ComponentGeneration(2))
        .expect("new attachment sender");
    rebound.ready().expect("rebound sender is current");
    plane
        .remove(&id("source"), ComponentGeneration(2))
        .expect("remove component");
    assert!(matches!(
        plane.sender(&id("source"), ComponentGeneration(2)),
        Err(ControlError::StaleComponent { .. })
    ));
    assert!(matches!(
        rebound.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
}

#[test]
fn routes_upstream_downstream_and_specific_neighbors() {
    let plane = ControlPlane::new(4).expect("create plane");
    let (upstream, mut upstream_rx) = attach(&plane, "upstream");
    let (middle, mut middle_rx) = attach(&plane, "middle");
    let (_, mut downstream_rx) = attach(&plane, "downstream");
    let (_, mut unrelated_rx) = attach(&plane, "unrelated");
    connect(&plane, &[("upstream", "middle"), ("middle", "downstream")]);

    assert_eq!(middle.id(), &id("middle"));
    assert_eq!(middle.generation(), ComponentGeneration(1));
    middle
        .notify_upstream(ControlNotification::Available)
        .expect("send upstream");
    middle
        .notify_downstream(ControlNotification::Custom {
            kind: "checkpoint".into(),
            payload: serde_json::json!({"sequence": 9}),
        })
        .expect("send downstream");
    let up = upstream_rx.try_recv().expect("upstream message");
    let down = downstream_rx.try_recv().expect("downstream message");
    for message in [&up, &down] {
        assert_eq!(message.from, id("middle"));
        assert_eq!(message.generation, ComponentGeneration(1));
        plane.validate_delivery(message).expect("current binding");
    }
    assert_eq!(up.direction, ControlDirection::Upstream);
    assert_eq!(up.notification, ControlNotification::Available);
    assert_eq!(down.direction, ControlDirection::Downstream);
    assert_eq!(
        down.notification,
        ControlNotification::Custom {
            kind: "checkpoint".into(),
            payload: serde_json::json!({"sequence": 9}),
        }
    );

    middle
        .notify_neighbor(upstream.id(), ControlNotification::NotReady)
        .expect("notify one upstream");
    middle
        .notify_neighbor(&id("downstream"), ControlNotification::Available)
        .expect("notify one downstream");
    assert_eq!(
        upstream_rx.try_recv().expect("targeted upstream").direction,
        ControlDirection::Upstream
    );
    assert_eq!(
        downstream_rx
            .try_recv()
            .expect("targeted downstream")
            .direction,
        ControlDirection::Downstream
    );
    assert!(matches!(
        middle_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        unrelated_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
}

#[test]
fn rejects_unrelated_indirect_unknown_and_self_destinations() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, _middle_rx) = attach(&plane, "middle");
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    let (_, mut unrelated_rx) = attach(&plane, "unrelated");
    connect(&plane, &[("source", "middle"), ("middle", "reaction")]);

    for destination in ["reaction", "unrelated", "missing", "source"] {
        assert_eq!(
            source.notify_neighbor(&id(destination), ControlNotification::Available),
            Err(ControlError::NotNeighbor {
                from: id("source"),
                to: id(destination),
            })
        );
    }
    assert!(reaction_rx.try_recv().is_err());
    assert!(unrelated_rx.try_recv().is_err());
}

#[test]
fn successful_fanout_reaches_every_neighbor_in_only_the_requested_direction() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (middle, mut middle_rx) = attach(&plane, "middle");
    let (_, first_upstream) = attach(&plane, "up-a");
    let (_, last_upstream) = attach(&plane, "up-z");
    let (_, first_downstream) = attach(&plane, "down-a");
    let (_, last_downstream) = attach(&plane, "down-z");
    connect(
        &plane,
        &[
            ("up-a", "middle"),
            ("up-z", "middle"),
            ("middle", "down-a"),
            ("middle", "down-z"),
        ],
    );
    middle
        .notify_upstream(ControlNotification::Available)
        .expect("upstream fanout");
    middle
        .notify_downstream(ControlNotification::NotReady)
        .expect("downstream fanout");
    for (mut receiver, direction, notification) in [
        (
            first_upstream,
            ControlDirection::Upstream,
            ControlNotification::Available,
        ),
        (
            last_upstream,
            ControlDirection::Upstream,
            ControlNotification::Available,
        ),
        (
            first_downstream,
            ControlDirection::Downstream,
            ControlNotification::NotReady,
        ),
        (
            last_downstream,
            ControlDirection::Downstream,
            ControlNotification::NotReady,
        ),
    ] {
        let message = receiver.try_recv().expect("fanout notification");
        assert_eq!(message.from, id("middle"));
        assert_eq!(message.direction, direction);
        assert_eq!(message.notification, notification);
        plane.validate_delivery(&message).expect("current binding");
        assert!(receiver.try_recv().is_err());
    }
    assert!(middle_rx.try_recv().is_err());
}

#[test]
fn full_fanout_reserves_atomically_and_releases_failed_reservations() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, mut first_rx) = attach(&plane, "a");
    let (_, mut last_rx) = attach(&plane, "z");
    connect(&plane, &[("source", "a"), ("source", "z")]);
    source
        .notify_neighbor(&id("z"), ControlNotification::Available)
        .expect("fill final recipient");
    let changes = plane.subscribe();

    assert_eq!(
        source.notify_downstream(ControlNotification::NotReady),
        Err(ControlError::QueueFull { recipient: id("z") })
    );
    assert!(!changes.has_changed().expect("live plane"));
    assert!(matches!(
        first_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    source
        .notify_neighbor(&id("a"), ControlNotification::Ready)
        .expect("failed reservation was released");
    assert_eq!(
        first_rx.try_recv().expect("first recipient").notification,
        ControlNotification::Ready
    );
    assert_eq!(
        last_rx
            .try_recv()
            .expect("original notification")
            .notification,
        ControlNotification::Available
    );
    assert!(last_rx.try_recv().is_err());
}

#[test]
fn closed_or_unattached_neighbor_rejects_without_partial_fanout() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, mut first_rx) = attach(&plane, "a");
    let (_, closed_rx) = attach(&plane, "z");
    connect(&plane, &[("source", "a"), ("source", "z")]);
    drop(closed_rx);
    assert_eq!(
        source.notify_downstream(ControlNotification::Available),
        Err(ControlError::Closed { recipient: id("z") })
    );
    assert!(first_rx.try_recv().is_err());
    connect(&plane, &[("source", "a"), ("source", "missing")]);
    assert_eq!(
        source.notify_downstream(ControlNotification::Available),
        Err(ControlError::Closed {
            recipient: id("missing")
        })
    );
    assert!(first_rx.try_recv().is_err());
}

#[test]
fn removal_replacement_and_same_generation_reattach_invalidate_handles() {
    let plane = ControlPlane::new(4).expect("create plane");
    let (old, _) = attach(&plane, "source");
    let old_clone = old.clone();
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    old.notify_downstream(ControlNotification::Available)
        .expect("old send");
    plane
        .remove(old.id(), old.generation())
        .expect("remove old attachment");
    assert!(matches!(
        old.notify_downstream(ControlNotification::Available),
        Err(ControlError::StaleComponent { .. })
    ));
    let old_message = reaction_rx.try_recv().expect("old queued message");
    assert!(matches!(
        plane.validate_delivery(&old_message),
        Err(ControlError::StaleComponent { .. })
    ));

    let (reattached, _) = attach(&plane, "source");
    assert!(matches!(
        old_clone.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
    assert!(matches!(
        plane.validate_delivery(&old_message),
        Err(ControlError::StaleComponent { .. })
    ));
    let (replacement, _) = plane
        .attach(id("source"), ComponentGeneration(2))
        .expect("newer generation");
    assert!(matches!(
        reattached.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
    assert!(matches!(
        plane.remove(&id("source"), ComponentGeneration(1)),
        Err(ControlError::StaleComponent { .. })
    ));
    assert!(matches!(
        plane.attach(id("source"), ComponentGeneration(1)),
        Err(ControlError::StaleComponent { .. })
    ));
    replacement
        .notify_downstream(ControlNotification::Available)
        .expect("late old operations did not remove replacement");
    plane
        .validate_delivery(&reaction_rx.try_recv().expect("replacement message"))
        .expect("replacement binding is current");
}

#[test]
fn replacing_recipient_invalidates_old_queue_even_at_same_generation() {
    let plane = ControlPlane::new(2).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (old_reaction, mut old_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("send to old recipient");
    let (_, mut new_rx) = attach(&plane, "reaction");
    let message = old_rx
        .try_recv()
        .expect("old mailbox retains queued message");
    assert!(matches!(
        plane.validate_delivery(&message),
        Err(ControlError::StaleComponent { id: stale, .. }) if stale == id("reaction")
    ));
    assert!(matches!(
        old_reaction.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
    source
        .notify_downstream(ControlNotification::Available)
        .expect("send to new attachment");
    plane
        .validate_delivery(&new_rx.try_recv().expect("new recipient message"))
        .expect("new attachment validates");
    assert!(matches!(
        old_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
}

#[test]
fn every_rebind_invalidates_queued_messages_including_identical_pairs() {
    let plane = ControlPlane::new(2).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("send before rebind");
    connect(&plane, &[("source", "reaction")]);
    let old = reaction_rx.try_recv().expect("queued old binding");
    assert!(matches!(
        plane.validate_delivery(&old),
        Err(ControlError::StaleConnection { .. })
    ));
    source
        .notify_downstream(ControlNotification::Available)
        .expect("surviving attachment uses current binding");
    let current = reaction_rx.try_recv().expect("current message");
    plane.validate_delivery(&current).expect("current binding");

    connect(&plane, &[]);
    assert!(matches!(
        source.notify_neighbor(&id("reaction"), ControlNotification::Available),
        Err(ControlError::NotNeighbor { .. })
    ));
    connect(&plane, &[("source", "reaction")]);
    assert!(matches!(
        plane.validate_delivery(&current),
        Err(ControlError::StaleConnection { .. })
    ));
}

#[test]
fn connection_sync_preserves_queued_messages_across_unrelated_node_and_link_changes() {
    let plane = ControlPlane::new(2).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, mut reaction_rx) = attach(&plane, "reaction");
    let retained = (id("source"), id("reaction"));
    connect(&plane, &[("source", "reaction")]);
    source.ready().expect("source ready without upstream");
    reaction.ready().expect("queue upstream readiness");
    source
        .notify_downstream(ControlNotification::Available)
        .expect("queue downstream notification");

    let (other_source, _other_source_rx) = attach(&plane, "other-source");
    let (other_reaction, mut other_reaction_rx) = attach(&plane, "other-reaction");
    let added = (id("other-source"), id("other-reaction"));
    let changes = plane.subscribe();
    plane
        .sync_connections([retained.clone(), added], [])
        .expect("add unrelated link");
    assert!(changes
        .has_changed()
        .expect("new link wakes the controller"));
    other_source
        .notify_downstream(ControlNotification::Available)
        .expect("new link can route");
    plane
        .validate_delivery(&other_reaction_rx.try_recv().expect("new link message"))
        .expect("new link has a valid token");
    plane
        .remove(other_reaction.id(), other_reaction.generation())
        .expect("remove unrelated node");
    plane
        .sync_connections([retained.clone()], [])
        .expect("remove unrelated link");
    let changes = plane.subscribe();
    plane
        .sync_connections([retained.clone(), retained], [])
        .expect("unchanged duplicate-normalized refresh");
    assert!(!changes
        .has_changed()
        .expect("unchanged refresh is read-only"));

    for (receiver, direction, notification) in [
        (
            &mut source_rx,
            ControlDirection::Upstream,
            ControlNotification::Ready,
        ),
        (
            &mut reaction_rx,
            ControlDirection::Downstream,
            ControlNotification::Available,
        ),
    ] {
        let message = receiver.try_recv().expect("retained queued message");
        assert_eq!(message.direction, direction);
        assert_eq!(message.notification, notification);
        plane
            .validate_delivery(&message)
            .expect("unrelated changes preserve the queued binding");
    }
    assert!(plane.is_ready(source.id(), source.generation()));
    assert!(plane.is_ready(reaction.id(), reaction.generation()));
    assert!(plane.downstream_ready(source.id()));
}

#[test]
fn connection_sync_rebind_invalidates_only_targeted_messages_in_both_directions() {
    let plane = ControlPlane::new(2).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (target, mut target_rx) = attach(&plane, "target");
    let (retained, mut retained_rx) = attach(&plane, "retained");
    let target_pair = (id("source"), id("target"));
    let retained_pair = (id("source"), id("retained"));
    connect(&plane, &[("source", "target"), ("source", "retained")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("queue downstream fanout");
    target
        .notify_upstream(ControlNotification::Available)
        .expect("queue targeted upstream message");
    retained
        .notify_upstream(ControlNotification::Available)
        .expect("queue retained upstream message");
    let changes = plane.subscribe();
    plane
        .sync_connections(
            [retained_pair, target_pair.clone()],
            [target_pair.clone(), target_pair],
        )
        .expect("rebind one pair");
    assert!(changes
        .has_changed()
        .expect("rebind wakes pending handlers"));

    for message in [
        target_rx.try_recv().expect("old target downstream"),
        source_rx.try_recv().expect("old target upstream"),
    ] {
        assert!(matches!(
            plane.validate_delivery(&message),
            Err(ControlError::StaleConnection { .. })
        ));
    }
    for message in [
        retained_rx.try_recv().expect("retained downstream"),
        source_rx.try_recv().expect("retained upstream"),
    ] {
        plane
            .validate_delivery(&message)
            .expect("untargeted queued binding is still valid");
    }
    source
        .notify_neighbor(target.id(), ControlNotification::Available)
        .expect("same attachment uses the fresh targeted binding");
    plane
        .validate_delivery(&target_rx.try_recv().expect("new target message"))
        .expect("rebound pair has a fresh valid token");
}

#[test]
fn connection_sync_removal_rejects_old_bindings_without_reviving_removed_peers() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _source_rx) = attach(&plane, "source");
    let (reaction, mut reaction_rx) = attach(&plane, "reaction");
    let (_, mut retained_rx) = attach(&plane, "retained");
    let removed = (id("source"), id("reaction"));
    let retained = (id("source"), id("retained"));
    connect(&plane, &[("source", "reaction"), ("source", "retained")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("queue on both bindings");
    plane
        .sync_connections([retained.clone()], [removed.clone()])
        .expect("removed rebound entries do not recreate links");
    let old = reaction_rx.try_recv().expect("old removed binding");
    assert!(matches!(
        plane.validate_delivery(&old),
        Err(ControlError::StaleConnection { .. })
    ));
    assert!(matches!(
        source.notify_neighbor(reaction.id(), ControlNotification::Available),
        Err(ControlError::NotNeighbor { .. })
    ));
    plane
        .validate_delivery(&retained_rx.try_recv().expect("unaffected binding"))
        .expect("removing one link preserves another");

    plane
        .sync_connections([retained.clone(), removed.clone()], [])
        .expect("re-add link with a new token");
    assert!(matches!(
        plane.validate_delivery(&old),
        Err(ControlError::StaleConnection { .. })
    ));
    source
        .notify_neighbor(reaction.id(), ControlNotification::Available)
        .expect("new binding routes");
    plane
        .remove(reaction.id(), reaction.generation())
        .expect("remove the recipient attachment");
    plane
        .sync_connections([retained, removed], [])
        .expect("synchronizing declared links cannot revive a peer");
    assert!(matches!(
        plane.validate_delivery(&reaction_rx.try_recv().expect("removed peer message")),
        Err(ControlError::StaleComponent { id: stale, .. }) if stale == id("reaction")
    ));
    assert!(matches!(
        source.notify_neighbor(reaction.id(), ControlNotification::Available),
        Err(ControlError::Closed { .. })
    ));
}

#[test]
fn connection_sync_validates_both_inputs_before_mutation() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _source_rx) = attach(&plane, "source");
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("queue a valid binding");
    let changes = plane.subscribe();
    for (pairs, rebound, invalid) in [
        (vec![(id("source"), id("source"))], vec![], id("source")),
        (
            vec![],
            vec![(id("reaction"), id("reaction"))],
            id("reaction"),
        ),
    ] {
        assert_eq!(
            plane.sync_connections(pairs, rebound),
            Err(ControlError::SelfConnection { id: invalid })
        );
        assert!(!changes.has_changed().expect("invalid sync is atomic"));
    }
    plane
        .validate_delivery(&reaction_rx.try_recv().expect("original queued message"))
        .expect("invalid input preserved existing membership and binding");
}

#[test]
fn public_message_fields_cannot_forge_membership_or_direction() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    let (_, _other_rx) = attach(&plane, "other");
    connect(&plane, &[("source", "reaction"), ("other", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("send");
    let message = reaction_rx.try_recv().expect("receive");
    let mut forged = message.clone();
    forged.from = id("other");
    assert!(matches!(
        plane.validate_delivery(&forged),
        Err(ControlError::StaleComponent { .. })
    ));
    let mut forged = message.clone();
    forged.generation = ComponentGeneration(9);
    assert!(matches!(
        plane.validate_delivery(&forged),
        Err(ControlError::StaleComponent { .. })
    ));
    let mut forged = message;
    forged.direction = ControlDirection::Upstream;
    assert!(matches!(
        plane.validate_delivery(&forged),
        Err(ControlError::StaleConnection { .. })
    ));
}

#[test]
fn readiness_is_explicit_persistent_and_tracks_all_current_downstream_peers() {
    let plane = ControlPlane::new(8).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (first, _first_rx) = attach(&plane, "first");
    let (second, _second_rx) = attach(&plane, "second");
    connect(&plane, &[("source", "first"), ("source", "second")]);
    assert!(!plane.downstream_ready(source.id()));
    assert!(plane.downstream_ready(first.id()));
    assert!(!plane.downstream_ready(&id("unknown")));
    first.ready().expect("first ready");
    assert!(!plane.downstream_ready(source.id()));
    second.ready().expect("second ready");
    assert!(plane.downstream_ready(source.id()));
    source_rx.try_recv().expect("first readiness message");
    source_rx.try_recv().expect("second readiness message");
    assert!(plane.downstream_ready(source.id()));
    second
        .notify_upstream(ControlNotification::Unavailable {
            reason: "idle data source".into(),
        })
        .expect("availability is separate");
    assert!(plane.downstream_ready(source.id()));
    second.not_ready().expect("withdraw readiness");
    assert!(!plane.downstream_ready(source.id()));
    second.ready().expect("ready again");
    plane
        .remove(first.id(), first.generation())
        .expect("remove ready peer");
    assert!(!plane.downstream_ready(source.id()));
    let (new_first, _new_rx) = attach(&plane, "first");
    assert!(!plane.downstream_ready(source.id()));
    new_first.ready().expect("new attachment must opt in");
    assert!(plane.downstream_ready(source.id()));
    connect(&plane, &[("source", "first"), ("source", "missing")]);
    assert!(!plane.downstream_ready(source.id()));
}

#[test]
fn is_ready_reads_only_current_generation_state_and_never_infers_startup() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (component, _receiver) = attach(&plane, "component");
    let changes = plane.subscribe();
    assert!(plane.downstream_ready(component.id()));
    assert!(!plane.is_ready(component.id(), component.generation()));
    assert!(!plane.is_ready(&id("missing"), ComponentGeneration(1)));
    assert!(!changes.has_changed().expect("read-only inspection"));

    component.ready().expect("explicit readiness");
    assert!(plane.is_ready(component.id(), component.generation()));
    assert!(!plane.is_ready(component.id(), ComponentGeneration(0)));
    assert!(!plane.is_ready(component.id(), ComponentGeneration(2)));
    component
        .not_ready()
        .expect("explicit readiness withdrawal");
    assert!(!plane.is_ready(component.id(), component.generation()));
    component.ready().expect("ready again");

    let (replacement, _replacement_rx) = plane
        .attach(id("component"), ComponentGeneration(2))
        .expect("replacement starts not ready");
    assert!(!plane.is_ready(component.id(), component.generation()));
    assert!(!plane.is_ready(replacement.id(), replacement.generation()));
    replacement.ready().expect("replacement reports readiness");
    assert!(plane.is_ready(replacement.id(), replacement.generation()));
    assert!(!plane.is_ready(component.id(), component.generation()));

    let (rebound, _rebound_rx) = plane
        .attach(id("component"), ComponentGeneration(2))
        .expect("same-generation reattach resets readiness");
    assert!(!plane.is_ready(rebound.id(), rebound.generation()));
    rebound.ready().expect("new attachment reports readiness");
    plane
        .remove(rebound.id(), rebound.generation())
        .expect("remove ready attachment");
    assert!(!plane.is_ready(rebound.id(), rebound.generation()));
}

#[test]
fn failed_readiness_fanout_is_not_a_hidden_state_change() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, _reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    reaction
        .notify_upstream(ControlNotification::Available)
        .expect("fill upstream queue");
    let changes = plane.subscribe();
    assert!(matches!(
        reaction.ready(),
        Err(ControlError::QueueFull { .. })
    ));
    assert!(!plane.downstream_ready(source.id()));
    assert!(!plane.is_ready(reaction.id(), reaction.generation()));
    assert!(!changes.has_changed().expect("live plane"));
    source_rx.try_recv().expect("drain initial notification");
    reaction.ready().expect("readiness accepted");
    assert!(plane.downstream_ready(source.id()));
    assert!(plane.is_ready(reaction.id(), reaction.generation()));
    assert!(changes.has_changed().expect("state change is observable"));
    assert!(matches!(
        reaction.not_ready(),
        Err(ControlError::QueueFull { .. })
    ));
    assert!(plane.downstream_ready(source.id()));
    assert!(plane.is_ready(reaction.id(), reaction.generation()));
}

#[test]
fn host_readiness_reset_ignores_full_inbox_but_rejects_stale_generations() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, _reaction_rx) = plane
        .attach(id("reaction"), ComponentGeneration(2))
        .expect("attach current generation");
    connect(&plane, &[("source", "reaction")]);
    reaction
        .ready()
        .expect("set readiness and fill upstream queue");
    assert!(matches!(
        reaction.not_ready(),
        Err(ControlError::QueueFull { .. })
    ));
    let mut changes = plane.subscribe();
    for generation in [ComponentGeneration(1), ComponentGeneration(3)] {
        assert_eq!(
            plane.reset_ready(reaction.id(), generation),
            Err(ControlError::StaleComponent {
                id: reaction.id().clone(),
                generation,
            })
        );
        assert!(plane.is_ready(reaction.id(), reaction.generation()));
        assert!(!changes
            .has_changed()
            .expect("stale reset is not a mutation"));
    }

    plane
        .reset_ready(reaction.id(), reaction.generation())
        .expect("host reset does not require upstream capacity");
    assert!(!plane.is_ready(reaction.id(), reaction.generation()));
    assert!(!plane.downstream_ready(source.id()));
    assert!(changes.has_changed().expect("reset wakes the controller"));
    assert!(matches!(
        reaction.notify_upstream(ControlNotification::Available),
        Err(ControlError::QueueFull { .. })
    ));
    let revision = *changes.borrow_and_update();
    plane
        .reset_ready(reaction.id(), reaction.generation())
        .expect("reset when already not ready");
    assert!(changes.has_changed().expect("every successful reset wakes"));
    assert_ne!(*changes.borrow(), revision);
    assert_eq!(
        source_rx
            .try_recv()
            .expect("original queued readiness")
            .notification,
        ControlNotification::Ready
    );
    assert!(matches!(
        source_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
}

#[tokio::test]
async fn readiness_watch_and_peer_delivery_are_independent_of_blocked_data() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, _reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    let mut changes = plane.subscribe();
    let (data_sender, mut data_receiver) = mpsc::channel(1);
    data_sender.send(1).await.expect("fill data queue");
    let mut blocked_data = Box::pin(data_sender.send(2));
    assert!(
        tokio::time::timeout(Duration::from_millis(1), blocked_data.as_mut())
            .await
            .is_err()
    );

    reaction.ready().expect("control does not wait for data");
    tokio::time::timeout(Duration::from_secs(1), changes.changed())
        .await
        .expect("readiness wakes independently")
        .expect("live watch");
    assert!(plane.downstream_ready(source.id()));
    let message = tokio::time::timeout(Duration::from_secs(1), source_rx.recv())
        .await
        .expect("control queue is responsive")
        .expect("readiness notification");
    assert_eq!(message.notification, ControlNotification::Ready);
    plane.validate_delivery(&message).expect("valid readiness");
    assert_eq!(data_receiver.try_recv().expect("data remains queued"), 1);
    blocked_data
        .await
        .expect("data completes only after capacity is freed");
    assert_eq!(data_receiver.recv().await, Some(2));
}

#[tokio::test]
async fn handler_is_object_safe_and_only_runs_when_the_host_polls_it() {
    struct Reply;

    #[async_trait]
    impl ControlHandler for Reply {
        async fn on_message(
            &self,
            message: PeerMessage,
            control: ComponentControl,
        ) -> anyhow::Result<()> {
            control.notify_neighbor(&message.from, ControlNotification::Available)?;
            Ok(())
        }
    }

    let plane = ControlPlane::new(1).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("send request");
    let message = reaction_rx.try_recv().expect("request");
    plane.validate_delivery(&message).expect("host validation");
    let handler: Arc<dyn ControlHandler> = Arc::new(Reply);
    let callback = handler.on_message(message, reaction);
    assert!(matches!(
        source_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    callback.await.expect("host polls callback");
    let reply = source_rx.try_recv().expect("handler replied");
    assert_eq!(reply.from, id("reaction"));
    assert_eq!(reply.direction, ControlDirection::Upstream);
    plane.validate_delivery(&reply).expect("valid response");
}

async fn assert_invalidation_aborts_waiting_handler(
    invalidate: impl FnOnce(&ControlPlane),
    expected: ControlError,
) -> Arc<ControlPlane> {
    struct DropSignal(Arc<AtomicBool>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct WaitingHandler {
        entered: Arc<tokio::sync::Notify>,
        dropped: Arc<AtomicBool>,
    }

    #[async_trait]
    impl ControlHandler for WaitingHandler {
        async fn on_message(
            &self,
            _message: PeerMessage,
            _control: ComponentControl,
        ) -> anyhow::Result<()> {
            let _drop_signal = DropSignal(self.dropped.clone());
            self.entered.notify_one();
            std::future::pending().await
        }
    }

    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _source_rx) = attach(&plane, "source");
    let (reaction, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("send request");
    let message = reaction_rx.try_recv().expect("request");
    let entered = Arc::new(tokio::sync::Notify::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let handler = WaitingHandler {
        entered: entered.clone(),
        dropped: dropped.clone(),
    };
    let mut supervised = Box::pin(async {
        let mut changes = plane.subscribe();
        plane.validate_delivery(&message)?;
        let binding = message.clone();
        let callback = handler.on_message(message, reaction.clone());
        tokio::pin!(callback);
        loop {
            tokio::select! {
                biased;
                changed = changes.changed() => {
                    changed.map_err(|_| ControlError::PlaneClosed)?;
                    plane.validate_delivery(&binding)?;
                }
                result = callback.as_mut() => {
                    result.expect("handler result");
                    return Ok::<(), ControlError>(());
                }
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::select! {
            _ = entered.notified() => {}
            result = supervised.as_mut() => {
                panic!("handler unexpectedly completed: {result:?}");
            }
        }
    })
    .await
    .expect("host polls handler until it waits");
    assert!(!dropped.load(Ordering::SeqCst));

    invalidate(&plane);
    let result = tokio::time::timeout(Duration::from_secs(1), supervised)
        .await
        .expect("invalidation wakes the host without any data operation");
    assert_eq!(result, Err(expected));
    assert!(dropped.load(Ordering::SeqCst));
    plane
}

#[tokio::test]
async fn rebind_watch_allows_host_to_abort_an_already_waiting_handler() {
    let plane = assert_invalidation_aborts_waiting_handler(
        |plane| connect(plane, &[("source", "reaction")]),
        ControlError::StaleConnection {
            from: id("source"),
            to: id("reaction"),
        },
    )
    .await;
    plane
        .sender(&id("source"), ComponentGeneration(1))
        .expect("sender generation did not change");
    plane
        .sender(&id("reaction"), ComponentGeneration(1))
        .expect("recipient generation did not change");
}

#[tokio::test]
async fn close_watch_allows_host_to_abort_an_already_waiting_handler() {
    let plane = assert_invalidation_aborts_waiting_handler(
        |plane| plane.close().expect("close control plane"),
        ControlError::PlaneClosed,
    )
    .await;
    assert!(!plane.is_ready(&id("source"), ComponentGeneration(1)));
    assert!(!plane.is_ready(&id("reaction"), ComponentGeneration(1)));
}

#[test]
fn readiness_survives_without_a_watch_subscriber_or_notification_recipient() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (reaction, _reaction_rx) = attach(&plane, "reaction");
    reaction.ready().expect("readiness with no upstream");
    let (source, _source_rx) = attach(&plane, "source");
    connect(&plane, &[("source", "reaction")]);
    let mut changes = plane.subscribe();
    assert!(*changes.borrow_and_update() > 0);
    assert!(plane.downstream_ready(source.id()));
    reaction.not_ready().expect("withdraw readiness");
    assert!(changes.has_changed().expect("watch retained state"));
    assert!(!plane.downstream_ready(source.id()));
}

#[test]
fn payload_bytes_escaped_json_and_depth_are_bounded_before_enqueue() {
    let plane = ControlPlane::new(2).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction")]);
    for notification in [
        ControlNotification::Unavailable {
            reason: "x".repeat(MAX_CONTROL_PAYLOAD_BYTES + 1),
        },
        ControlNotification::Custom {
            kind: "x".repeat(MAX_CONTROL_PAYLOAD_BYTES),
            payload: Value::Null,
        },
        ControlNotification::Custom {
            kind: String::new(),
            payload: Value::String("\0".repeat(MAX_CONTROL_PAYLOAD_BYTES / 6 + 1)),
        },
        ControlNotification::Custom {
            kind: String::new(),
            payload: Value::Array(vec![Value::Null; MAX_CONTROL_PAYLOAD_BYTES]),
        },
    ] {
        assert!(matches!(
            source.notify_downstream(notification),
            Err(ControlError::PayloadTooLarge { .. })
        ));
    }
    let mut payload = Value::Null;
    for _ in 0..=MAX_CONTROL_JSON_DEPTH {
        payload = Value::Array(vec![payload]);
    }
    assert!(matches!(
        source.notify_downstream(ControlNotification::Custom {
            kind: "deep".into(),
            payload,
        }),
        Err(ControlError::PayloadTooDeep { .. })
    ));
    assert!(reaction_rx.try_recv().is_err());

    source
        .notify_downstream(ControlNotification::Unavailable {
            reason: "x".repeat(MAX_CONTROL_PAYLOAD_BYTES),
        })
        .expect("reason exactly at limit");
    source
        .notify_downstream(ControlNotification::Custom {
            kind: String::new(),
            payload: Value::String("x".repeat(MAX_CONTROL_PAYLOAD_BYTES - 2)),
        })
        .expect("encoded JSON exactly at limit");
    assert!(reaction_rx.try_recv().is_ok());
    assert!(reaction_rx.try_recv().is_ok());
}

#[test]
fn an_inconsistent_bootstrap_request_is_invalid_with_its_reason_not_too_large() {
    let port = |name: &str| drasi_contracts::PortId::try_new(name).expect("port");
    let request = drasi_contracts::BootstrapRequest {
        session: drasi_contracts::BootstrapSessionId::new(),
        subscriber: id("reaction"),
        input_port: port("input"),
        output_port: port("output"),
        persistent: false,
        state: None,
        origin: None,
        resume: true,
        replay_after: None,
        labels: None,
        catch_up_after: None,
    };
    let error = ControlNotification::BootstrapRequest(request.clone())
        .validate_payload()
        .expect_err("a resume needs persistent state");
    let ControlError::InvalidPayload { source } = &error else {
        panic!("expected an invalid payload, got {error:?}");
    };
    assert!(source.to_string().contains("resumed bootstrap session"));

    let oversized = drasi_contracts::BootstrapRequest {
        resume: false,
        state: Some(vec![0; drasi_contracts::MAX_BOOTSTRAP_STATE_BYTES + 1].into()),
        ..request
    };
    assert!(matches!(
        ControlNotification::BootstrapRequest(oversized).validate_payload(),
        Err(ControlError::PayloadTooLarge { .. })
    ));
}

#[test]
fn invalid_topology_is_atomic_and_duplicate_pairs_do_not_duplicate_delivery() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, _) = attach(&plane, "source");
    let (_, mut reaction_rx) = attach(&plane, "reaction");
    connect(&plane, &[("source", "reaction"), ("source", "reaction")]);
    source
        .notify_downstream(ControlNotification::Available)
        .expect("one slot suffices for duplicate pair");
    let queued = reaction_rx.try_recv().expect("one message");
    assert!(matches!(
        plane.set_connections([(id("source"), id("source"))]),
        Err(ControlError::SelfConnection { .. })
    ));
    plane
        .validate_delivery(&queued)
        .expect("failed topology change preserved binding");
    assert!(reaction_rx.try_recv().is_err());
}

#[test]
fn close_revokes_handles_readiness_and_queued_messages_and_drops_senders() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (source, mut source_rx) = attach(&plane, "source");
    let (reaction, mut reaction_rx) = attach(&plane, "reaction");
    let retrieved = plane
        .sender(source.id(), source.generation())
        .expect("retrieve sealed sender");
    connect(&plane, &[("source", "reaction")]);
    source.ready().expect("ready without upstream recipients");
    reaction
        .ready()
        .expect("reaction readiness enqueued upstream");
    source
        .notify_downstream(ControlNotification::Available)
        .expect("fill downstream queue");
    let mut changes = plane.subscribe();

    plane.close().expect("close with both queues full");
    assert!(changes.has_changed().expect("closure wakes the controller"));
    let revision = *changes.borrow_and_update();
    for control in [&source, &reaction, &retrieved, &source.clone()] {
        assert!(!plane.is_ready(control.id(), control.generation()));
        assert!(!plane.downstream_ready(control.id()));
        assert_eq!(control.ready(), Err(ControlError::PlaneClosed));
        assert_eq!(control.not_ready(), Err(ControlError::PlaneClosed));
        assert_eq!(
            control.notify_upstream(ControlNotification::Available),
            Err(ControlError::PlaneClosed)
        );
        assert_eq!(
            control.notify_downstream(ControlNotification::Available),
            Err(ControlError::PlaneClosed)
        );
        assert_eq!(
            control.notify_neighbor(&id("reaction"), ControlNotification::Available),
            Err(ControlError::PlaneClosed)
        );
        assert!(matches!(
            plane.sender(control.id(), control.generation()),
            Err(ControlError::PlaneClosed)
        ));
    }
    for receiver in [&mut source_rx, &mut reaction_rx] {
        let buffered = receiver.try_recv().expect("previously accepted message");
        assert_eq!(
            plane.validate_delivery(&buffered),
            Err(ControlError::PlaneClosed)
        );
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
    }
    assert_eq!(
        plane.set_connections([(id("source"), id("reaction"))]),
        Err(ControlError::PlaneClosed)
    );
    assert_eq!(
        plane.sync_connections([], []),
        Err(ControlError::PlaneClosed)
    );
    assert_eq!(
        plane.remove(source.id(), source.generation()),
        Err(ControlError::PlaneClosed)
    );
    assert!(matches!(
        plane.attach(id("source"), ComponentGeneration(2)),
        Err(ControlError::PlaneClosed)
    ));
    plane.close().expect("repeated close is idempotent");
    assert!(!changes
        .has_changed()
        .expect("no change after terminal closure"));
    assert_eq!(*changes.borrow(), revision);
}

#[test]
fn closure_is_permanent_even_for_empty_planes_and_reopen_requires_a_new_plane() {
    let empty = ControlPlane::new(1).expect("empty plane");
    empty.close().expect("close without endpoints");
    assert!(matches!(
        empty.attach(id("component"), ComponentGeneration(1)),
        Err(ControlError::PlaneClosed)
    ));
    assert!(matches!(
        empty.sender(&id("component"), ComponentGeneration(1)),
        Err(ControlError::PlaneClosed)
    ));

    let old_plane = ControlPlane::new(1).expect("old plane");
    let (old, mut old_rx) = attach(&old_plane, "component");
    old_plane.close().expect("close disconnected component");
    assert_eq!(old.ready(), Err(ControlError::PlaneClosed));
    let new_plane = ControlPlane::new(1).expect("new plane");
    let (new, _new_rx) = attach(&new_plane, "component");
    new.ready().expect("same ID and generation on fresh plane");
    assert!(new_plane.is_ready(new.id(), new.generation()));
    assert!(!old_plane.is_ready(old.id(), old.generation()));
    assert_eq!(old.ready(), Err(ControlError::PlaneClosed));
    assert!(matches!(
        old_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
}

#[test]
fn control_handles_do_not_keep_the_graph_or_mailboxes_alive() {
    let plane = ControlPlane::new(1).expect("create plane");
    let (control, mut receiver) = attach(&plane, "component");
    let clone = control.clone();
    let sender = plane
        .sender(control.id(), control.generation())
        .expect("retrieved sender");
    drop(plane);
    assert_eq!(control.ready(), Err(ControlError::PlaneClosed));
    assert_eq!(clone.not_ready(), Err(ControlError::PlaneClosed));
    assert_eq!(sender.ready(), Err(ControlError::PlaneClosed));
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
}
