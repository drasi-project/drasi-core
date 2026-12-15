// Copyright 2024 The Drasi Authors.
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

use clap::Parser;

use std::{env, sync::Arc};

use drasi_core::{
    evaluation::functions::FunctionRegistry,
    interface::{AccumulatorIndex, ElementIndex},
    query::QueryBuilder,
};
use drasi_functions_cypher::CypherFunctionSet;
use drasi_query_cypher::CypherParser;
use drasi_state_store_garnet::{
    element_index::GarnetElementIndex, result_index::GarnetResultIndex, GarnetSessionControl,
    GarnetSessionState,
};
use drasi_state_store_rocksdb::{
    element_index::RocksDbElementIndex, open_unified_db, result_index::RocksDbResultIndex,
    RocksDbMemoryBudget, RocksDbSessionControl, RocksDbSessionState, RocksIndexOptions,
};

use test_run::{IndexType, TestRunArgs, TestRunConfig, TestRunResult};

mod models;
mod scenario;
mod test_run;

#[allow(clippy::print_stdout, clippy::unwrap_used)]
#[tokio::main]
async fn main() {
    let args = TestRunArgs::parse();

    // println!("{:#?}", args);

    let test_run_config = TestRunConfig::new(args);

    let scenarios = scenario::get_scenarios(
        &test_run_config.scenario,
        test_run_config.iterations,
        test_run_config.seed,
    );

    if scenarios.is_empty() {
        println!("Scenario {} not found", test_run_config.scenario);
        return;
    }

    println!("--------------------------------");
    println!("Drasi Query Component Perf Tests");
    println!("--------------------------------");
    println!("Test Run Config: \n{test_run_config:?}\n");

    for scenario in scenarios {
        let mut result: TestRunResult = TestRunResult::new(
            scenario.get_scenario_config().name.clone(),
            test_run_config.element_index_type,
            test_run_config.result_index_type,
        );

        let scenario_config = scenario.get_scenario_config();
        println!("--------------------------------");
        println!("Scenario - {}", scenario_config.name);
        println!("--------------------------------");
        println!(" - Scenario Config: \n{scenario_config:?}\n");
        println!(" - Initializing Scenario...");

        let query_id = drasi_core::ComponentId::generate();

        let function_registry = Arc::new(FunctionRegistry::new()).with_cypher_function_set();
        let parser = Arc::new(CypherParser::new(function_registry.clone()));
        let mut builder = QueryBuilder::new(&scenario_config.query, parser)
            .with_function_registry(function_registry);

        // Reject mixed persistent backends — session transactions require a single backend
        if matches!(
            (
                test_run_config.element_index_type,
                test_run_config.result_index_type
            ),
            (IndexType::RocksDb, IndexType::Redis) | (IndexType::Redis, IndexType::RocksDb)
        ) {
            panic!("Mixed persistent backends (RocksDB + Redis) are not supported — session transactions require a single backend");
        }

        // Open shared Redis connection and session state if either index type needs it
        let (redis_connection, garnet_session_state) = if test_run_config.element_index_type
            == IndexType::Redis
            || test_run_config.result_index_type == IndexType::Redis
        {
            let url = match env::var("REDIS_URL") {
                Ok(url) => url,
                Err(_) => "redis://127.0.0.1:6379".to_string(),
            };
            let client = redis::Client::open(url.as_str()).unwrap();
            let con = client.get_multiplexed_async_connection().await.unwrap();
            let session_state = Arc::new(GarnetSessionState::new(con.clone()));
            (Some(con), Some(session_state))
        } else {
            (None, None)
        };

        // Open shared RocksDB if either index type needs it (avoids LOCK conflict
        // from opening the same unified DB path twice)
        let (rocks_db, rocks_session_state, rocks_options) = if test_run_config.element_index_type
            == IndexType::RocksDb
            || test_run_config.result_index_type == IndexType::RocksDb
        {
            let options = RocksIndexOptions::new(false, false, RocksDbMemoryBudget::default());
            let path = match env::var("ROCKS_PATH") {
                Ok(p) => p,
                Err(_) => "test-data".to_string(),
            };
            let db = open_unified_db(
                &path,
                &drasi_core::interface::StorageScope::default(),
                &query_id,
                &options,
            )
            .unwrap();
            let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
            (Some(db), Some(session_state), Some(options))
        } else {
            (None, None, None)
        };

        // Configure the correct element index
        builder = match test_run_config.element_index_type {
            IndexType::Memory => builder,
            IndexType::Redis => {
                let con = redis_connection.clone().unwrap();
                let session_state = garnet_session_state.clone().unwrap();
                let element_index = GarnetElementIndex::new(
                    &drasi_core::interface::StorageScope::default(),
                    &query_id,
                    con,
                    false,
                    session_state,
                );

                builder.with_element_index(Arc::new(element_index))
            }
            IndexType::RocksDb => {
                let db = rocks_db.clone().unwrap();
                let session_state = rocks_session_state.clone().unwrap();
                let options = rocks_options.clone().unwrap();
                let element_index = RocksDbElementIndex::new(db, options.clone(), session_state);
                element_index.clear().await.unwrap();

                builder.with_element_index(Arc::new(element_index))
            }
        };

        // Configure the correct result index
        builder = match test_run_config.result_index_type {
            IndexType::Memory => builder,
            IndexType::Redis => {
                let con = redis_connection.clone().unwrap();
                let session_state = garnet_session_state.clone().unwrap();
                let ari = GarnetResultIndex::new(
                    &drasi_core::interface::StorageScope::default(),
                    &query_id,
                    con,
                    session_state,
                );

                builder.with_result_index(Arc::new(ari))
            }
            IndexType::RocksDb => {
                let db = rocks_db.unwrap();
                let session_state = rocks_session_state.clone().unwrap();
                let options = rocks_options.unwrap();
                let ari = RocksDbResultIndex::new(db, session_state, options);
                ari.clear().await.unwrap();

                builder.with_result_index(Arc::new(ari))
            }
        };

        // Wire session control for persistent indexes
        if let Some(session_state) = rocks_session_state {
            let session_control = Arc::new(RocksDbSessionControl::new(session_state));
            builder = builder.with_session_control(session_control);
        } else if let Some(session_state) = garnet_session_state {
            let session_control = Arc::new(GarnetSessionControl::new(session_state));
            builder = builder.with_session_control(session_control);
        }

        let cq = builder.build().await;

        println!(" - Bootstrapping Scenario...");
        let mut bootstrap_change_stream_iter = scenario.get_bootstrap_source_change_stream();
        result.start_bootstrap();
        for source_change in bootstrap_change_stream_iter.iter() {
            // println!("source_change: {:#?}", source_change);
            result.start_bootstrap_event();
            let _change_result = cq.process_source_change(source_change).await.unwrap();
            result.end_bootstrap_event();
            // println!("_change_result: {:#?}", _change_result);
        }
        result.end_bootstrap();
        // println!("Bootstrap result: {:#?}", result);

        println!(" - Running Scenario... ");
        let mut scenario_change_stream_iter = scenario.get_scenario_source_change_stream();
        result.start_run();
        for source_change in scenario_change_stream_iter.iter() {
            // println!("source_change: {:#?}", source_change);
            result.start_run_event();
            let _change_result = cq.process_source_change(source_change).await.unwrap();
            result.end_run_event();
            // println!("change_result: {:#?}", _change_result);
        }
        result.end_run();
        println!(" - Result: {result:#?}");
    }
}
