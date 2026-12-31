// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use proc_macro2::{Span, TokenStream};
use proc_macro_crate::{crate_name, FoundCrate};
use quote::quote;
use syn::Ident;

/// The crates that have the module `contract`, in the order in which they are
/// looked for in the manifest of the author.
const CRATES: [&str; 3] = ["drasi-contracts", "drasi-plugin-sdk", "drasi-lib"];

/// The path of the module `contract`, from the crate of the author.
pub(crate) fn contract_path() -> syn::Result<TokenStream> {
    for name in CRATES {
        let found = match crate_name(name) {
            // The tests of a crate name it as any other crate does.
            Ok(FoundCrate::Itself) => name.replace('-', "_"),
            Ok(FoundCrate::Name(found)) => found,
            Err(_) => continue,
        };
        let found = Ident::new(&found, Span::call_site());
        return Ok(quote!(::#found::contract));
    }
    Err(syn::Error::new(
        Span::call_site(),
        "the Cargo.toml of a component needs the dependency `drasi-plugin-sdk`",
    ))
}
