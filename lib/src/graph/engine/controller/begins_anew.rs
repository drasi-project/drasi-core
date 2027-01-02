// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The store of a logged graph has failed (L4, LG4, T2). Its runner has ended, and every object
//! comes back from it.
//!
//! No component has failed. The graph does what it does after a crash, and the process lives on:
//! every object goes, every component is Pending and waits for the store, the log is opened again as
//! at the start ([`super::data_flow::log_opens`]), and the graph goes on from what the store has.
//! Nobody asks anything of the graph before every object is gone.

use super::*;
use crate::graph::DisposeReason;

/// Every object goes, and the graph is as at first. What an operation means that ends meanwhile
/// says [`Operations::ends_with_the_store`].
///
/// # Errors
///
/// Returns [`GraphError::Cancelled`] when the graph ends.
pub(super) async fn begins_anew(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
) -> GraphResult<()> {
    operations.cuts_what_goes_on(graph);
    operations.come_to_their_end(graph, cancel).await?;
    operations.disposes_every_object(graph)?;
    operations.come_to_their_end(graph, cancel).await?;
    let cause = lets_the_runner_go(graph).await;
    operations.the_store_fails_the_change(cause);
    // Each connection comes with the next runner, also one that was still to be made.
    for edge in graph.snapshot.edges.iter() {
        bind(graph, edge)?;
    }
    for index in graph.order.clone() {
        operations.is_as_at_first(graph, index)?;
    }
    update(graph, |state| state.began_anew = Some(Utc::now()));
    follow_graph(graph);
    operations.dependencies_changed();
    super::super::registry::publish(graph);
    Ok(())
}

/// What stands for the component until it has an object.
fn declared(graph: &Graph, id: &ComponentId) -> GraphResult<NodeObject> {
    let specification = graph.snapshot.specifications.get(id);
    let component_type = specification.and_then(|it| graph.component_types.get(&it.implementation));
    if let Some((specification, component_type)) = specification.zip(component_type) {
        return Ok(NodeObject::Deferred {
            specification: Arc::new(specification.clone()),
            component_type: component_type.clone(),
        });
    }
    let it = GraphSelection::Exact(vec![id.clone()]);
    let it = graph.snapshot.select(it)?.components.into_iter().next();
    let it = it.ok_or_else(|| topology("a component of the graph is not in its definition"))?;
    Ok(NodeObject::Unresolved(Arc::new(it)))
}

impl Operations {
    /// The object of each build, start and update goes, whatever its hook comes to. So nobody waits
    /// for that.
    fn cuts_what_goes_on(&mut self, graph: &Graph) {
        for active in self.active.values() {
            if matches!(
                active.operation,
                Operation::Create | Operation::Start | Operation::Reconfigure
            ) {
                active.abort.abort();
            }
        }
        for &index in &graph.order {
            if self.staging.contains_key(&index) || graph.components[index].staged.is_taken() {
                drop(self.discard(graph, index, DisposeReason::Replacement));
            }
        }
    }

    /// Waits until no operation goes on. Each has its time limit, and no runner holds one up.
    async fn come_to_their_end(
        &mut self,
        graph: &mut Graph,
        cancel: &mut watch::Receiver<bool>,
    ) -> GraphResult<()> {
        let metadata_changes = graph.metadata_changes.clone();
        while !self.active.is_empty() || !self.staging.is_empty() {
            tokio::select! {
                _ = cancelled(cancel) => return Err(GraphError::Cancelled),
                completion = self.futures.next() => {
                    if let Some(completion) = completion { self.complete(graph, completion)?; }
                }
                _ = metadata_changes.notified() => publish_changes(graph),
            }
        }
        Ok(())
    }

    /// Calls the `stop` and the `dispose` of each object, each of them once. The data stays.
    fn disposes_every_object(&mut self, graph: &Graph) -> GraphResult<()> {
        for &index in &graph.order {
            let slot = &graph.components[index];
            let is_there = {
                let lease = slot.take()?;
                lease.attempted || lease.component.is_constructed() && !lease.disposed
            };
            if is_there {
                let aborts = &slot.stop_aborts;
                aborts.store(true, std::sync::atomic::Ordering::Release);
                let data_stays = Retirement::preserve(DisposeReason::Replacement);
                self.launch_cleanup(graph, index, Operation::Dispose, Some(data_stays))?;
            }
        }
        Ok(())
    }

    /// The component has no object, no failure and no operation from before (LG4). It is built when
    /// the log is open, and starts if it is to run. One whose removal has begun stays as it is,
    /// and leaves with the next try of that.
    fn is_as_at_first(&mut self, graph: &mut Graph, index: usize) -> GraphResult<()> {
        let generation = ComponentGeneration(graph.next_generation);
        let next = graph.next_generation.checked_add(1);
        graph.next_generation =
            next.ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
        let slot = graph.components[index].clone();
        let id = &slot.id;
        slot.gives_up_the_staged();
        let mut lease = slot.take()?;
        let before = std::mem::replace(&mut *lease, Instance::new(declared(graph, id)?));
        destroys(id, before);
        lease.publish_built();
        drop(lease);
        slot.has_another_object(generation);
        self.forget(index);
        self.forget_switch(graph, index);
        self.failure_stop.remove(&index);
        if self.leaving.contains(id) || graph.waits_for_its_change(id).is_some() {
            return Ok(());
        }
        super::publish_disposing(graph, id);
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.is_built_anew(generation);
            }
        });
        let waits = absent_for_build(graph, index);
        self.defer_creation(graph, index, Operation::Create, waits);
        if starts_by_itself(graph, id) {
            self.pending_auto_start.entry(index).or_default();
        }
        Ok(())
    }

    /// An operation has ended after the store had failed (L4). The failure is none of the component,
    /// and what a hook of the clean-up says holds nothing back (LG4). Returns whether nothing is left
    /// to do for the operation.
    pub(super) fn ends_with_the_store(
        &mut self,
        graph: &Graph,
        active: &mut Active,
        completion: &mut Completion,
    ) -> bool {
        let index = completion.index;
        let slot = &graph.components[index];
        let is_done = matches!(completion.result, Ok(Ok(())));
        match completion.operation {
            Operation::Stop | Operation::Dispose => {
                if let Some(exchanged) = &mut *slot.exchanged.lock_recover() {
                    exchanged.not_placed = None;
                }
                let Ok(Err(error)) = std::mem::replace(&mut completion.result, Ok(Ok(()))) else {
                    return false;
                };
                log::warn!("The store of the graph has failed, and so has a clean-up: {error}");
                if let Ok(mut lease) = slot.take() {
                    match completion.operation {
                        Operation::Stop => lease.attempted = false,
                        _ => lease.disposed = true,
                    }
                }
                return false;
            }
            // Who waits for its pause goes on.
            Operation::Process if self.quiescing.contains(&index) => {
                completion.result = Ok(Ok(()));
                return false;
            }
            Operation::Process => {}
            _ if is_done => return false,
            Operation::Create => {
                // Its object goes as every other, if it has one.
                update(graph, |state| {
                    if let Some(node) = state.components.get_mut(&slot.id) {
                        node.realization = RealizationState::Created;
                        node.lifecycle = ComponentLifecycle::Stopped;
                    }
                });
            }
            Operation::Start => {
                let starting = self.starting.iter_mut();
                for group in starting.filter(|group| group.selected.contains(&index)) {
                    let outcome = StartOutcome::NotCreated;
                    group.outcomes.insert(slot.id.clone(), outcome);
                }
            }
            Operation::Reconfigure | Operation::Stage | Operation::Discard => {}
        }
        if let Some(reply) = active.reply.take() {
            let _ = reply.send(Err(GraphError::OperationInProgress));
        }
        true
    }
}
