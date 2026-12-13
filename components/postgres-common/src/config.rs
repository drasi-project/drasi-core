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

//! Connection configuration shared by PostgreSQL replication and snapshots.

pub use drasi_network_common::client_tls::TlsMode;

/// The default `sslMode` of the source and its bootstrap providers for a
/// connection to `host`: `require`, or `prefer` for a loopback host.
pub fn default_tls_mode(host: &str) -> TlsMode {
    TlsMode::default_for_host(host)
}
