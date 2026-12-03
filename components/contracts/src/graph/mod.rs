// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Graph wiring: ports, port formats and connections, pipe admission, source and
//! query exchange data, producer identity, input positions and scheduling.

pub(crate) mod admission;
pub mod exchange;
pub(crate) mod input_position;
pub(crate) mod port_formats;
#[doc(hidden)]
pub mod ports;
pub(crate) mod primary_ports;
pub(crate) mod producer_identity;
pub(crate) mod scheduling;
