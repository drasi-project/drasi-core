// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_core::interface::SessionControl;

use shared_tests::index::result_index as cases;

use super::*;
use crate::session_state::GarnetSessionControl;

/// The shared conformance tests, over [`crate::server_in_memory`].
/// `tests/scenario_tests.rs` runs the same cases against a real server.
macro_rules! conforms {
    ($($case:ident)*) => {$(
        #[tokio::test]
        async fn $case() {
            let connection = crate::server_in_memory::connect().await;
            let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
            let results = GarnetResultIndex::new(
                &StorageScope::default(),
                &ComponentId::generate(),
                connection,
                session_state.clone(),
            );
            let session: Arc<dyn SessionControl> = Arc::new(GarnetSessionControl::new(session_state));
            cases::$case(&results, &session).await;
        }
    )*};
}

conforms! {
    a_step_clears_the_results
    keys_that_join_to_one_text_have_their_own_values
    a_set_has_its_numbers_in_order
}
