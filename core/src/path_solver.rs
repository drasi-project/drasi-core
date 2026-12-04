// Copyright 2025 The Drasi Authors.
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

pub mod match_path;
pub mod solution;

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use async_stream::stream;
use futures::{stream::StreamExt, FutureExt, Stream};
#[cfg(feature = "parallel_solver")]
use tokio::{
    sync::Semaphore,
    task::{JoinError, JoinHandle},
};

use self::solution::MatchPathSolution;
use crate::{
    evaluation::{context::QueryVariables, EvaluationError},
    interface::{ElementIndex, ElementResult, ElementStream, IndexError, QueryClock},
    models::{Element, ElementReference},
};

#[cfg(feature = "parallel_solver")]
const MAX_CONCURRENT_SOLUTIONS: usize = 10;

#[derive(Debug, Clone)]
pub struct MatchSolveContext<'a> {
    pub variables: &'a QueryVariables,
    pub clock: Arc<dyn QueryClock>,
}

impl<'a> MatchSolveContext<'a> {
    pub fn new(variables: &'a QueryVariables, clock: Arc<dyn QueryClock>) -> MatchSolveContext<'a> {
        MatchSolveContext { variables, clock }
    }
}

enum SolveDirection {
    Outward,
    Inward,
}

pub struct MatchPathSolver {
    element_index: Arc<dyn ElementIndex>,
}

impl MatchPathSolver {
    pub fn new(element_index: Arc<dyn ElementIndex>) -> MatchPathSolver {
        MatchPathSolver { element_index }
    }

    #[tracing::instrument(skip_all, level = "debug")]
    pub async fn solve(
        &self,
        path: Arc<match_path::MatchPath>,
        anchor_element: Arc<Element>,
        anchor_slot: usize,
    ) -> Result<HashMap<u64, solution::MatchPathSolution>, EvaluationError> {
        self.solve_with_exclusion(path, anchor_element, anchor_slot, None)
            .boxed()
            .await
    }

    pub(crate) async fn solve_with_exclusion(
        &self,
        path: Arc<match_path::MatchPath>,
        anchor_element: Arc<Element>,
        anchor_slot: usize,
        excluded: Option<ElementReference>,
    ) -> Result<HashMap<u64, solution::MatchPathSolution>, EvaluationError> {
        if excluded_element(&anchor_element, excluded.as_ref()) {
            return Ok(HashMap::new());
        }
        let total_slots = path.slots.len();
        let mut start_solution = MatchPathSolution::new(total_slots, anchor_slot);
        start_solution.enqueue_slot(anchor_slot, Some(anchor_element));

        let sol_stream = create_solution_stream(
            start_solution,
            path.clone(),
            self.element_index.clone(),
            excluded,
        )
        .await;

        let mut result = HashMap::new();
        tokio::pin!(sol_stream);

        while let Some(o) = sol_stream.next().await {
            match o {
                Ok((hash, solution)) => {
                    result.insert(hash, solution);
                }
                Err(e) => return Err(e),
            }
        }

        let shadowed: Vec<_> = result
            .iter()
            .filter(|(_, solution)| solution.solved_slots.values().any(Option::is_none))
            .filter(|(_, solution)| {
                result
                    .values()
                    .any(|other| other.extends_optional_nulls(solution, &path))
            })
            .map(|(signature, _)| *signature)
            .collect();
        for signature in shadowed {
            result.remove(&signature);
        }
        Ok(result)
    }
}

enum SolutionStreamCommand {
    Partial(MatchPathSolution),
    Complete((u64, MatchPathSolution)),
    Error(EvaluationError),
    #[cfg(feature = "parallel_solver")]
    Panic(JoinError),
    Unsolvable,
}

async fn create_solution_stream(
    initial_sol: MatchPathSolution,
    path: Arc<match_path::MatchPath>,
    element_index: Arc<dyn ElementIndex>,
    excluded: Option<ElementReference>,
) -> impl Stream<Item = Result<(u64, MatchPathSolution), EvaluationError>> {
    #[cfg(feature = "parallel_solver")]
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_SOLUTIONS));

    stream! {
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<SolutionStreamCommand>();
        // INVARIANT: the solver's own receiver, forwarder and semaphore outlive every send and
        // acquire here; a panicking solution task is re-raised on the consumer.
        #[allow(clippy::expect_used)]
        cmd_tx
            .send(SolutionStreamCommand::Partial(initial_sol))
            .expect("the solver holds its own receiver");
        let mut inflight = 0;

        #[cfg(feature = "parallel_solver")]
        let (task_tx, mut task_rx) = tokio::sync::mpsc::unbounded_channel::<JoinHandle<()>>();

        #[cfg(feature = "parallel_solver")]
        {
            let cmd_tx2 = cmd_tx.clone();
            tokio::spawn(async move {
                while let Some(task) = task_rx.recv().await {
                    if let Err(err) = task.await {
                        // The stream may already be gone; then nobody needs the report.
                        let _ = cmd_tx2.send(SolutionStreamCommand::Panic(err));
                    }
                }
            });
        }

        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                SolutionStreamCommand::Partial(solution) => {
                    inflight += 1;
                    let path = path.clone();
                    let element_index = element_index.clone();
                    let cmd_tx = cmd_tx.clone();
                    let excluded = excluded.clone();

                    #[cfg(not(feature = "parallel_solver"))]
                    try_complete_solution(solution, path, element_index, cmd_tx, excluded).await;

                    #[cfg(feature = "parallel_solver")]
                    {
                        let permits = permits.clone();
                        let task = tokio::spawn(async move {
                            // INVARIANT: the solver's own receiver, forwarder and semaphore outlive every send and
                            // acquire here; a panicking solution task is re-raised on the consumer.
                            #[allow(clippy::expect_used)]
                            let _permit = permits.acquire().await.expect("the solver never closes its semaphore");
                            try_complete_solution(solution, path, element_index, cmd_tx, excluded).await;
                        });
                        // INVARIANT: the solver's own receiver, forwarder and semaphore outlive every send and
                        // acquire here; a panicking solution task is re-raised on the consumer.
                        #[allow(clippy::expect_used)]
                        task_tx.send(task).expect("the task forwarder runs until its senders drop");
                    }
                },
                SolutionStreamCommand::Complete((hash, solution)) => {
                    inflight -= 1;
                    yield Ok((hash, solution));
                },
                SolutionStreamCommand::Error(e) => {
                    yield Err(e);
                    break;
                },
                // INVARIANT: a panicking solution task is re-raised on the consumer.
                #[cfg(feature = "parallel_solver")]
                #[allow(clippy::panic)]
                SolutionStreamCommand::Panic(e) => {
                    panic!("Error in solution task: {e:?}");
                },
                SolutionStreamCommand::Unsolvable => {
                    inflight -= 1;
                },
            }

            if inflight == 0 {
                break;
            }
        }
    }
}

/// Sends a solver command. A closed channel means the consumer dropped the
/// solution stream, so the search is abandoned.
fn emit(
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<SolutionStreamCommand>,
    command: SolutionStreamCommand,
) -> Result<(), ()> {
    cmd_tx.send(command).map_err(|_| ())
}

#[tracing::instrument(skip_all, level = "debug")]
async fn try_complete_solution(
    solution: MatchPathSolution,
    path: Arc<match_path::MatchPath>,
    element_index: Arc<dyn ElementIndex>,
    cmd_tx: tokio::sync::mpsc::UnboundedSender<SolutionStreamCommand>,
    excluded: Option<ElementReference>,
) {
    if search_solution(solution, path, element_index, &cmd_tx, excluded)
        .await
        .is_ok()
    {
        let _ = emit(&cmd_tx, SolutionStreamCommand::Unsolvable);
    }
}

/// Advances one partial solution. `Ok` means the branch ended unsolved; `Err`
/// means it already reported its outcome or the consumer is gone.
async fn search_solution(
    mut solution: MatchPathSolution,
    path: Arc<match_path::MatchPath>,
    element_index: Arc<dyn ElementIndex>,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<SolutionStreamCommand>,
    excluded: Option<ElementReference>,
) -> Result<(), ()> {
    while let Some((slot_num, element)) = solution.slot_cursors.pop_front() {
        solution.mark_slot_solved(slot_num, element.clone());

        if solution.solution_signature().is_some() {
            solution.clear_incomplete_optional_paths(&path);
            if let Some(hash) = solution.solution_signature() {
                emit(cmd_tx, SolutionStreamCommand::Complete((hash, solution)))?;
                // A completed solution is not also unsolvable.
                return Err(());
            }
        }

        let slot = &path.slots[slot_num];
        let mut alt_by_slot = HashMap::new();

        for out_slot in &slot.out_slots {
            if solution.is_slot_solved(*out_slot) {
                continue;
            }

            let adjacent_elements = alt_by_slot.entry(*out_slot).or_insert_with(Vec::new);
            let mut found_adjacent = false;

            if let Some(element) = &element {
                let mut adjacent_stream = match get_adjacent_elements(
                    element_index.clone(),
                    element.clone(),
                    *out_slot,
                    SolveDirection::Outward,
                )
                .await
                {
                    Ok(s) => s,
                    Err(e) => {
                        emit(cmd_tx, SolutionStreamCommand::Error(e.into()))?;
                        return Err(());
                    }
                };

                while let Some(adjacent_element) = adjacent_stream.next().await {
                    match adjacent_element {
                        Ok(adjacent_element) => {
                            if excluded_element(&adjacent_element, excluded.as_ref()) {
                                continue;
                            }
                            found_adjacent = true;
                            adjacent_elements.push(Some(adjacent_element));
                        }
                        Err(e) => {
                            emit(cmd_tx, SolutionStreamCommand::Error(e.into()))?;
                            return Err(());
                        }
                    }
                }
            }

            if path.slots[*out_slot].optional && !found_adjacent {
                adjacent_elements.push(None);
            }
        }

        for in_slot in &slot.in_slots {
            if solution.is_slot_solved(*in_slot) {
                continue;
            }

            let adjacent_elements = alt_by_slot.entry(*in_slot).or_insert_with(Vec::new);
            let mut found_adjacent = false;

            if let Some(element) = &element {
                let mut adjacent_stream = match get_adjacent_elements(
                    element_index.clone(),
                    element.clone(),
                    *in_slot,
                    SolveDirection::Inward,
                )
                .await
                {
                    Ok(s) => s,
                    Err(e) => {
                        emit(cmd_tx, SolutionStreamCommand::Error(e.into()))?;
                        return Err(());
                    }
                };

                while let Some(adjacent_element) = adjacent_stream.next().await {
                    match adjacent_element {
                        Ok(adjacent_element) => {
                            if excluded_element(&adjacent_element, excluded.as_ref()) {
                                continue;
                            }
                            found_adjacent = true;
                            adjacent_elements.push(Some(adjacent_element));
                        }
                        Err(e) => {
                            emit(cmd_tx, SolutionStreamCommand::Error(e.into()))?;
                            return Err(());
                        }
                    }
                }
            }

            if path.slots[*in_slot].optional && !found_adjacent {
                adjacent_elements.push(None);
            }
        }

        let mut pointers = BTreeMap::new();

        for (slot, adjacent_elements) in &mut alt_by_slot {
            match adjacent_elements.len() {
                0 => {}
                1 => {
                    if let Some(element) = adjacent_elements.pop() {
                        solution.enqueue_slot(*slot, element);
                    }
                }
                _ => {
                    pointers.insert(*slot, 0);
                }
            }
        }

        if pointers.is_empty() {
            continue;
        }

        let mut permutations = vec![pointers];

        while let Some(mut p) = permutations.pop() {
            let mut alt_solution = solution.clone();

            for (slot, pointer) in &p {
                if let Some(adjacent_element) = alt_by_slot
                    .get(slot)
                    .and_then(|elements| elements.get(*pointer))
                {
                    alt_solution.enqueue_slot(*slot, adjacent_element.clone());
                }
            }

            emit(cmd_tx, SolutionStreamCommand::Partial(alt_solution))?;

            for (slot, pointer) in &mut p {
                let alternatives = alt_by_slot.get(slot).map_or(0, Vec::len);
                if *pointer + 1 < alternatives {
                    *pointer += 1;
                    permutations.push(p);
                    break;
                } else {
                    *pointer = 0;
                }
            }
        }
    }
    if let Some(component) = unvisited_component(&path, &solution) {
        let anchor = component
            .iter()
            .copied()
            .find(|slot| !path.slots[*slot].optional)
            .unwrap_or(component[0]);
        let mut candidates = match element_index.get_slot_elements(anchor).await {
            Ok(candidates) => candidates,
            Err(error) => {
                emit(cmd_tx, SolutionStreamCommand::Error(error.into()))?;
                return Err(());
            }
        };
        let mut found = false;
        while let Some(candidate) = candidates.next().await {
            match candidate {
                Ok(element) if !excluded_element(&element, excluded.as_ref()) => {
                    found = true;
                    let mut branch = solution.clone();
                    branch.enqueue_slot(anchor, Some(element));
                    emit(cmd_tx, SolutionStreamCommand::Partial(branch))?;
                }
                Ok(_) => {}
                Err(error) => {
                    emit(cmd_tx, SolutionStreamCommand::Error(error.into()))?;
                    return Err(());
                }
            }
        }
        if !found && component.iter().all(|slot| path.slots[*slot].optional) {
            for slot in component {
                solution.enqueue_slot(slot, None);
            }
            emit(cmd_tx, SolutionStreamCommand::Partial(solution))?;
        }
    }
    Ok(())
}

fn unvisited_component(
    path: &match_path::MatchPath,
    solution: &MatchPathSolution,
) -> Option<Vec<usize>> {
    let mut visited = vec![false; path.slots.len()];
    for root in 0..path.slots.len() {
        if visited[root] {
            continue;
        }
        let mut pending = vec![root];
        let mut component = Vec::new();
        while let Some(slot) = pending.pop() {
            if visited[slot] {
                continue;
            }
            visited[slot] = true;
            component.push(slot);
            pending.extend(
                path.slots[slot]
                    .in_slots
                    .iter()
                    .chain(&path.slots[slot].out_slots)
                    .copied(),
            );
        }
        if component.iter().all(|slot| !solution.is_slot_solved(*slot)) {
            component.sort_unstable();
            return Some(component);
        }
    }
    None
}

fn excluded_element(element: &Element, excluded: Option<&ElementReference>) -> bool {
    let Some(excluded) = excluded else {
        return false;
    };
    element.reference() == excluded
        || matches!(element, Element::Relation { in_node, out_node, .. } if in_node == excluded || out_node == excluded)
}

#[tracing::instrument(skip_all, level = "debug")]
async fn get_adjacent_elements(
    element_index: Arc<dyn ElementIndex>,
    element: Arc<Element>,
    target_slot: usize,
    direction: SolveDirection,
) -> Result<ElementStream, IndexError> {
    match element.as_ref() {
        Element::Node {
            metadata,
            properties: _,
        } => match direction {
            SolveDirection::Outward => Ok(element_index
                .get_slot_elements_by_inbound(target_slot, &metadata.reference)
                .await?),
            SolveDirection::Inward => Ok(element_index
                .get_slot_elements_by_outbound(target_slot, &metadata.reference)
                .await?),
        },
        Element::Relation {
            metadata: _,
            in_node,
            out_node,
            properties: _,
        } => {
            let adjacent_ref = match direction {
                SolveDirection::Outward => out_node,
                SolveDirection::Inward => in_node,
            };

            match element_index
                .get_slot_element_by_ref(target_slot, adjacent_ref)
                .await?
            {
                Some(adjacent_element) => Ok(Box::pin(tokio_stream::once::<ElementResult>(Ok(
                    adjacent_element,
                )))),
                None => Ok(Box::pin(tokio_stream::empty::<ElementResult>())),
            }
        }
    }
}
