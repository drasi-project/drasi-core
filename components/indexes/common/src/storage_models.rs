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

//! The stored forms of elements, property values and aggregation
//! accumulators. Future-queue entries differ per backend and stay there.

#[cfg(feature = "redis")]
mod redis_args;
pub mod stored_accumulator;
pub mod stored_element;
pub mod stored_value;
#[cfg(test)]
mod tests;

pub use stored_accumulator::{StoredValueAccumulator, StoredValueAccumulatorContainer};
pub use stored_element::{
    StoredElement, StoredElementContainer, StoredElementMetadata, StoredElementReference,
    StoredRelation,
};
pub use stored_value::{StoredValue, StoredValueMap};
