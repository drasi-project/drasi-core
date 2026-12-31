// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The macros of the component contract (`drasi_contracts::contract`).
//!
//! An author never names this crate: `drasi-contracts` and the plugin SDK
//! export its macros beside the traits that they are used with.

#![warn(missing_docs)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]

mod component;
mod contract_path;
mod settings;
#[cfg(test)]
mod tests;

use proc_macro::TokenStream;

/// Makes a struct the settings of a component. The marks of a field are in
/// `#[setting(..)]`: `default = <value>`, `keeps_data`, `live`, `secret` and
/// `skip`. A field of the type `Secret` is a secret without the mark too.
#[proc_macro_derive(Settings, attributes(setting))]
pub fn derive_settings(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    settings::expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Makes a type a component: `#[component("publisher/name")]` on its `impl` of
/// `Source`, `ContinuousModel`, `Reaction`, `BootstrapProvider` or `Service`.
///
/// It moves what every role shares into the `impl` of `Component`, writes the
/// kind, and writes `type Settings = Self` and `build` when both are absent.
#[proc_macro_attribute]
pub fn component(kind: TokenStream, item: TokenStream) -> TokenStream {
    let kind = syn::parse_macro_input!(kind as syn::LitStr);
    let item = syn::parse_macro_input!(item as syn::ItemImpl);
    component::expand(&kind, item)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
