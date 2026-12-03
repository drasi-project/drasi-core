// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Versioned encodings of component messages: the envelope, the JSON and binary
//! envelope codecs, and the graph-change and query-output codecs.

#[doc(hidden)]
pub mod binary_codec;
#[doc(hidden)]
pub mod codec;
pub(crate) mod component_data;
#[doc(hidden)]
pub mod envelope;
#[doc(hidden)]
pub mod graph_codec;
#[doc(hidden)]
pub mod query_codec;
