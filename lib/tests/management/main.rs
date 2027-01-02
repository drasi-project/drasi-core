// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: DrasiLib management and configuration: identities, snapshots, selectors and reconstruction.

#[path = "../support/mod.rs"]
mod support;

mod a_query_in_a_whole_change;
mod a_stop_during_a_change;
mod a_taken_name;
mod active_and_staged;
mod already_so;
mod an_earlier_change;
mod answers;
mod applied_or_put_back;
mod apply_definition;
mod begins_again;
mod change_while_data_flows;
mod comes_back;
mod component_api_parity;
mod component_creation_identity;
mod component_log;
mod configuration_batch_identity;
mod configuration_snapshot;
mod drasilib_api;
mod drasilib_unit;
mod during_a_change;
mod each_time_it_comes_back;
mod erasures;
mod every_way_it_comes_back;
mod every_way_its_inputs_change;
mod failures_and_ends;
mod flow_at_a_component;
mod graph_as_data;
mod graph_kind;
mod host_components;
mod how_a_change_stops;
mod idle;
mod instance;
mod isolated_scope;
mod keeping_ends;
mod larger_graphs;
mod managed_identity;
mod new_data_path;
mod open_change;
mod opens;
mod port_transforms;
mod program_components;
mod public_component_selectors;
mod quick_updates;
mod real_query;
mod reconciliation_order;
mod reconstruction_definitions;
mod removal_that_waits;
mod rules_definition;
mod rules_findings;
mod rules_metrics;
mod rules_plumbing;
mod running_changes;
mod settled;
mod starting_data;
mod stop_at_once;
mod stores;
mod stories;
mod supplied;
mod supplied_all_or_nothing;
mod to_run;
mod unit_change;
mod unit_replay;
mod until_its_way_out;
mod whatever_its_sender_does;
mod while_an_update_is_confirmed;
mod whole_change_while_data_flows;
