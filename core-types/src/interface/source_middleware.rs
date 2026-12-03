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

use std::sync::Arc;

use async_trait::async_trait;

use crate::models::{SourceChange, SourceMiddlewareConfig};

use super::{ElementIndex, MiddlewareError, MiddlewareSetupError};

/// A transform applied to a source's changes before a query evaluates them.
#[async_trait]
pub trait SourceMiddleware: Send + Sync {
    /// Transforms one change into zero or more changes; `element_index` holds the
    /// query's current elements.
    async fn process(
        &self,
        source_change: SourceChange,
        element_index: &dyn ElementIndex,
    ) -> Result<Vec<SourceChange>, MiddlewareError>;
}

/// Creates source middleware of one kind.
pub trait SourceMiddlewareFactory: Send + Sync {
    /// Returns the middleware kind this factory creates.
    fn name(&self) -> String;
    /// Creates a middleware instance from its configuration.
    fn create(
        &self,
        config: &SourceMiddlewareConfig,
    ) -> Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError>;
}
