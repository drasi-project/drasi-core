// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared webhook configuration, parsing, routing and graph mapping. The
//! routes' authentication runs in `drasi_network_common::security::Authenticator`.

pub mod config;
pub mod cors;
pub mod published;
pub mod route_matcher;
