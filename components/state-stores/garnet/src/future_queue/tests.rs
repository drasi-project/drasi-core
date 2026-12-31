// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared conformance tests of the queue, over [`crate::server_in_memory`].
//! `tests/scenario_tests.rs` runs the same cases against a real server.

use std::future::Future;

use drasi_core::interface::SessionControl;
use shared_tests::index::future_queue as cases;

use super::*;
use crate::session_state::GarnetSessionControl;

/// Runs one case on an empty queue.
async fn check<C, F>(case: C)
where
    C: FnOnce(Arc<GarnetFutureQueue>, Arc<dyn SessionControl>) -> F,
    F: Future<Output = ()>,
{
    let connection = crate::server_in_memory::connect().await;
    let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
    let queue = GarnetFutureQueue::new(
        &StorageScope::default(),
        &ComponentId::generate(),
        connection,
        session_state.clone(),
    );
    let session = Arc::new(GarnetSessionControl::new(session_state));
    case(Arc::new(queue), session).await;
}

macro_rules! conforms {
    ($($case:ident)*) => {$(
        #[tokio::test]
        async fn $case() {
            check(|queue, session| async move { cases::$case(&*queue, &session).await }).await;
        }
    )*};
}

conforms! {
    push_always
    push_not_exists
    push_overwrite
    clear_removes_all
    same_due_time_entries_are_tracked_separately
    a_step_sees_what_it_pushed
    a_step_pops_only_what_is_due
    a_step_pushes_again_what_it_popped
    an_undone_step_leaves_the_queue_as_it_was
    a_step_clears_the_queue
    an_undone_push_is_forgotten
    parts_that_join_to_one_text_make_two_entries
}
