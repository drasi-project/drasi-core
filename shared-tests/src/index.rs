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

pub mod element_index;
pub mod future_queue;
pub mod output;
pub mod result_index;

/// Pairs of identities (a namespace and an id) that are one text when a store joins the
/// two parts with nothing between them, or with a colon. The last pair is the text of
/// the relations of [`HUB`] in the slot [`JOINED`], if a store writes their kind first.
const JOINED_IDS: [[(&str, &str); 2]; 3] = [
    [("orders", "1x"), ("orders1", "x")],
    [("shop:orders", "x"), ("shop", "orders:x")],
    [("$in", "source1:hub:1"), ("$out", "source1:hub:1")],
];

/// The element that the relations of a test connect with the others.
const HUB: (&str, &str) = ("source1", "hub");

/// The match slot of the relations of a test.
const JOINED: usize = 1;
