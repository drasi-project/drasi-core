// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Transactional PostgreSQL destinations.
//!
//! The stored-procedure reaction keeps its per-consumer destination cursor in
//! [`session`].

pub mod session;
