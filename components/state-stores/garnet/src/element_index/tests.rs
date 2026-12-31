// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared conformance tests of the element index and its archive, over
//! [`crate::server_in_memory`]. `tests/scenario_tests.rs` runs the same cases against a
//! real server.

use drasi_core::interface::SessionControl;
use shared_tests::index::element_index as cases;

use super::*;
use crate::session_state::GarnetSessionControl;

async fn elements_with_session() -> (GarnetElementIndex, Arc<dyn SessionControl>) {
    let connection = crate::server_in_memory::connect().await;
    let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
    let elements = GarnetElementIndex::new(
        &StorageScope::default(),
        &ComponentId::generate(),
        connection,
        true,
        session_state.clone(),
    );
    (elements, Arc::new(GarnetSessionControl::new(session_state)))
}

macro_rules! conforms {
    ($($case:ident)*) => {$(
        #[tokio::test]
        async fn $case() {
            let (elements, session) = elements_with_session().await;
            cases::$case(&elements, &session).await;
        }
    )*};
}

conforms! {
    a_step_moves_a_node_between_joins
    an_archive_keeps_the_elements_apart
    a_step_clears_the_elements
    a_step_clears_the_archive
    ids_that_join_to_one_text_name_two_elements
    names_that_join_to_one_text_are_two_join_keys
    a_join_compares_whole_values
    ids_that_join_to_one_text_have_their_own_versions
    an_archive_has_one_version_for_each_time
}
