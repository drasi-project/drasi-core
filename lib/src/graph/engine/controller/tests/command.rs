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

use super::super::*;
use crate::test_fixtures::scripted::graph_source;

#[tokio::test]
async fn ready_command_queues_alternate_without_starvation() {
    let (sender, mut receiver) = command_channel();
    for _ in 0..COMMAND_CAPACITY {
        sender.try_send(Command::AutoStart).unwrap();
        let (reply, _response) = oneshot::channel();
        sender
            .send(Command::HandleStop {
                component: crate::test_fixtures::component_id(753),
                generation: ComponentGeneration(1),
                reply,
            })
            .await
            .unwrap();
    }
    for _ in 0..COMMAND_CAPACITY {
        assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
        assert!(matches!(
            receiver.recv().await,
            Some(Command::HandleStop { .. })
        ));
    }
    assert!(receiver.recv().now_or_never().is_none());
}

#[tokio::test]
async fn closing_one_command_queue_keeps_the_other_receivable() {
    for close_regular in [false, true] {
        let (sender, mut receiver) = command_channel();
        let (remaining, closed) = if close_regular {
            (sender.construction, sender.regular)
        } else {
            (sender.regular, sender.construction)
        };
        drop(closed);
        assert!(receiver.recv().now_or_never().is_none());
        remaining
            .send(ContextualCommand {
                command: Command::AutoStart,
                context: Default::default(),
            })
            .await
            .unwrap();
        assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
        drop(remaining);
        assert!(receiver.recv().await.is_none());
    }
}

#[test]
fn a_built_object_is_published_without_a_topology_or_status_change() {
    let id = ComponentId::generate();
    let (specification, component_type) = graph_source(id.clone());
    let graph = Graph::builder("metadata-publication")
        .component(
            ComponentName::try_new("metadata-source").unwrap(),
            specification,
            component_type,
        )
        .build()
        .unwrap();
    let before = graph.registry.borrow().clone();
    let slot = &graph.components[graph.ids[&id]];
    {
        let _changed = MetadataChange(slot);
    }
    assert!(graph.metadata_changes.lock_recover().contains(&id));
    update(&graph, |_| {});
    let after = graph.registry.borrow().clone();
    assert!(Arc::ptr_eq(&before.desired, &after.desired));
    assert!(before
        .observed
        .components
        .ptr_eq(&after.observed.components));
    assert!(graph.metadata_changes.lock_recover().is_empty());

    slot.take().unwrap().publish_built();
    assert!(graph.metadata_changes.lock_recover().contains(&id));
}

#[tokio::test]
async fn construction_does_not_remove_backpressure_or_block_handle_stop() {
    let (sender, mut receiver) = command_channel();
    for _ in 0..COMMAND_CAPACITY {
        sender.try_send(Command::AutoStart).unwrap();
    }
    assert!(matches!(
        sender.try_send(Command::AutoStart),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    let send = sender.send(Command::AutoStart);
    tokio::pin!(send);
    assert!(futures::poll!(&mut send).is_pending());
    assert!(receiver.recv_during_construction().now_or_never().is_none());
    let (reply, _response) = oneshot::channel();
    sender
        .send(Command::HandleStop {
            component: crate::test_fixtures::component_id(753),
            generation: ComponentGeneration(1),
            reply,
        })
        .await
        .unwrap();
    assert!(matches!(
        receiver.recv_during_construction().await,
        Some(Command::HandleStop { .. })
    ));
    assert!(futures::poll!(&mut send).is_pending());
    assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
    send.await.unwrap();
    for _ in 0..COMMAND_CAPACITY {
        assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
    }
    assert!(receiver.recv().now_or_never().is_none());
}
