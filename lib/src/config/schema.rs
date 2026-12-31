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

pub use drasi_contracts::{ComponentId, ComponentName, QueryJoinConfig, QueryJoinKeyConfig};

/// The default instance identifier, `drasi-lib`.
pub(crate) fn default_instance_id() -> String {
    "drasi-lib".to_string()
}

#[cfg(test)]
mod tests {
    use crate::schema::normalize_table_label;

    #[test]
    fn normalize_table_label_strips_schema_prefix() {
        assert_eq!(normalize_table_label("public.users"), "users");
        assert_eq!(normalize_table_label("dbo.orders"), "orders");
        assert_eq!(normalize_table_label("customers"), "customers");
    }
}
