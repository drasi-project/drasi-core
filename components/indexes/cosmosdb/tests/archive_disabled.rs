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

//! Temporal reads on an index created with `enable_archive = false` must return
//! `IndexError::ArchiveNotEnabled` instead of silently returning nothing.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use drasi_core::interface::{ElementArchiveIndex, IndexError, SessionControl};
use drasi_core::models::{ElementReference, TimestampBound, TimestampRange};
use drasi_index_cosmosdb::{
    element_index::CosmosElementIndex, CosmosDbIndexProvider, CosmosSessionControl,
    CosmosSessionState,
};
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use tokio::sync::OnceCell;

struct SharedCosmos {
    _guard: CosmosEmulatorGuard,
    provider: CosmosDbIndexProvider,
}

static SHARED_COSMOS: OnceCell<SharedCosmos> = OnceCell::const_new();

async fn shared_cosmos() -> &'static SharedCosmos {
    SHARED_COSMOS
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let provider = CosmosDbIndexProvider::with_account_key(
                guard.endpoint(),
                guard.key(),
                "drasi_archive_tests",
                "indexes",
            )
            .with_emulator_mode(true)
            .with_auto_create_resources(true);
            let _ = provider.container_client().await.unwrap();
            SharedCosmos {
                _guard: guard,
                provider,
            }
        })
        .await
}

async fn build_index(
    query_id: &str,
    archive_enabled: bool,
) -> (CosmosElementIndex, CosmosSessionControl) {
    let container = shared_cosmos()
        .await
        .provider
        .container_client()
        .await
        .unwrap();
    let session_state = Arc::new(CosmosSessionState::new(query_id, container));
    let session_control = CosmosSessionControl::new(session_state.clone());
    let index = CosmosElementIndex::new(query_id, archive_enabled, session_state);
    (index, session_control)
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn get_element_as_at_archive_disabled() {
    let (index, _) = build_index("archive-disabled-as-at", false).await;
    let result = index
        .get_element_as_at(&ElementReference::new("source1", "node1"), 1000)
        .await;
    assert!(matches!(result, Err(IndexError::ArchiveNotEnabled)));
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn get_element_versions_archive_disabled() {
    let (index, _) = build_index("archive-disabled-versions", false).await;
    for from in [
        TimestampBound::Included(0),
        TimestampBound::StartFromPrevious(0),
    ] {
        let result = index
            .get_element_versions(
                &ElementReference::new("source1", "node1"),
                TimestampRange { from, to: 2000 },
            )
            .await;
        assert!(matches!(result, Err(IndexError::ArchiveNotEnabled)));
    }
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn archive_reads_with_archive_enabled() {
    let (index, session_control) = build_index("archive-enabled", true).await;

    session_control.begin().await.unwrap();

    let as_at = index
        .get_element_as_at(&ElementReference::new("source1", "node1"), 1000)
        .await;
    assert!(matches!(as_at, Ok(None)));

    let versions = index
        .get_element_versions(
            &ElementReference::new("source1", "node1"),
            TimestampRange {
                from: TimestampBound::Included(0),
                to: 2000,
            },
        )
        .await;
    assert!(versions.is_ok());

    session_control.rollback().unwrap();
}
