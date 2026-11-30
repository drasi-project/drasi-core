// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Transactional PostgreSQL destinations.
//!
//! The stored-procedure sink keeps its per-consumer destination cursor in
//! [`progress`].

pub mod progress;
