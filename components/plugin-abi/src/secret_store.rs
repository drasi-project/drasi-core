// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Secret-store provider protocol (category `providers::category::SECRET_STORE`).
//!
//! A REQUEST carries the named MessagePack map `{name}` and a successful reply
//! the named MessagePack map `{value}`. Names are 1..=`MAX_NAME_BYTES` bytes of
//! UTF-8 without control characters; values are at most `MAX_VALUE_BYTES`.
//! There is deliberately no listing or enumeration request.

/// The version of the secret-store request protocol.
pub const PROTOCOL_VERSION: u32 = 1;
/// The longest secret name, in bytes.
pub const MAX_NAME_BYTES: usize = 1024;
/// The longest secret value, in bytes.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
/// Upper bound of an encoded REQUEST payload.
pub const MAX_REQUEST_BYTES: usize = MAX_NAME_BYTES + 64;
/// Upper bound of an encoded REQUEST reply.
pub const MAX_REPLY_BYTES: usize = MAX_VALUE_BYTES + 64;
