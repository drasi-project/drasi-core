// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, ImplItem, ItemImpl, LitStr, Result};

use crate::contract_path::contract_path;

/// Each role trait, with the role as a kind has it.
const ROLES: [(&str, &str); 5] = [
    ("Source", "source"),
    ("ContinuousModel", "continuous-model"),
    ("Reaction", "reaction"),
    ("BootstrapProvider", "bootstrap-provider"),
    ("Service", "service"),
];

/// The methods that every role shares.
const SHARED: [&str; 11] = [
    "build",
    "ports",
    "loses",
    "initialize",
    "start",
    "pause",
    "resume",
    "stop",
    "dispose",
    "settings_changed",
    "present_state",
];

pub(crate) fn expand(name: &LitStr, item: ItemImpl) -> Result<TokenStream> {
    let role = item.trait_.as_ref().and_then(|(_, path, _)| {
        let role = &path.segments.last()?.ident;
        ROLES.iter().find(|(name, _)| role == name)
    });
    let Some((_, role)) = role else {
        return Err(Error::new_spanned(
            &item.self_ty,
            "`#[component]` goes on an `impl` of Source, ContinuousModel, Reaction, \
             BootstrapProvider or Service",
        ));
    };
    let kind = kind_of(name, role)?;

    let (shared, own): (Vec<_>, Vec<_>) = item.items.iter().cloned().partition(is_shared);
    let has = |name: &str| shared.iter().any(|item| is_method(item, name));
    if !["source", "continuous-model"].contains(role) {
        if let Some(item) = shared.iter().find(|item| is_method(item, "present_state")) {
            return Err(Error::new_spanned(
                item,
                "only a Source and a ContinuousModel have an OUT port, so only they have a \
                 `present_state`",
            ));
        }
    }
    let has_settings = shared.iter().any(|item| matches!(item, ImplItem::Type(_)));
    match (has_settings, has("build")) {
        (true, false) => {
            return Err(Error::new_spanned(
                &item.self_ty,
                "a component with settings of another type needs `fn build(settings, build)`",
            ))
        }
        (false, true) => {
            return Err(Error::new_spanned(
                &item.self_ty,
                "a component with `build` needs `type Settings = ..`",
            ))
        }
        _ => {}
    }
    let contract = contract_path()?;
    let written = (!has_settings).then(|| {
        quote! {
            type Settings = Self;

            fn build(settings: Self, _: &#contract::Build) -> #contract::Result<Self> {
                ::std::result::Result::Ok(settings)
            }
        }
    });
    let gives_state = has("present_state");
    let takes_new_settings = has("settings_changed");

    let ItemImpl {
        attrs,
        generics,
        self_ty,
        trait_,
        ..
    } = &item;
    let role_trait = trait_.as_ref().map(|(_, path, _)| path);
    let role_name = role_trait.and_then(|path| path.segments.last().map(|last| &last.ident));
    let (impl_generics, _, where_clause) = generics.split_for_impl();
    Ok(quote! {
        #(#attrs)*
        #[automatically_derived]
        impl #impl_generics #contract::Component for #self_ty #where_clause {
            const KIND: &'static str = #kind;
            const GIVES_STATE: bool = #gives_state;
            const TAKES_NEW_SETTINGS: bool = #takes_new_settings;

            #written
            #(#shared)*

            fn into_object(self) -> #contract::ComponentObject {
                #contract::ComponentObject::#role_name(::std::boxed::Box::new(self))
            }
        }

        #(#attrs)*
        impl #impl_generics #role_trait for #self_ty #where_clause {
            #(#own)*
        }
    })
}

fn is_shared(item: &ImplItem) -> bool {
    match item {
        ImplItem::Type(item) => item.ident == "Settings",
        ImplItem::Fn(item) => SHARED.iter().any(|name| item.sig.ident == name),
        _ => false,
    }
}

fn is_method(item: &ImplItem, name: &str) -> bool {
    matches!(item, ImplItem::Fn(item) if item.sig.ident == name)
}

/// `example/counter` of a source is `example.source/counter`.
fn kind_of(name: &LitStr, role: &str) -> Result<String> {
    let text = name.value();
    let parts = text.split_once('/');
    match parts.filter(|(publisher, name)| is_kebab(publisher) && is_kebab(name)) {
        Some((publisher, name)) => Ok(format!("{publisher}.{role}/{name}")),
        None => Err(Error::new_spanned(
            name,
            "the kind is written \"publisher/name\", each lowercase words of letters and digits \
             joined by hyphens",
        )),
    }
}

/// The rule of `drasi_contracts::Kind`, which a macro cannot depend on.
fn is_kebab(value: &str) -> bool {
    value.split('-').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}
