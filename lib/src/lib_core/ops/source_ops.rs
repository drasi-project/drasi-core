// Copyright 2025 The Drasi Authors.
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

//! Source reads of [`DrasiLib`] that the change API uses.

use crate::config::ComponentId;
use crate::error::Result;
use crate::lib_core::DrasiLib;
use crate::schema::SourceSchema;

impl DrasiLib {
    /// Returns the source-data schema of the source with this UUID.
    ///
    /// A source without schema discovery returns `None`; discovery and
    /// lifecycle errors remain errors.
    pub(crate) async fn get_source_schema_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<Option<SourceSchema>> {
        self.inspection.get_source_schema_by_id(id).await
    }
}
