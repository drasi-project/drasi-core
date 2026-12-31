// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::collections::BTreeSet;

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::{
    ext::IdentExt, spanned::Spanned, Attribute, Data, DeriveInput, Error, Expr, ExprLit, Field,
    Fields, Ident, Lit, Meta, Result, Type,
};

use crate::contract_path::contract_path;

/// What `#[setting(..)]` says about a field.
#[derive(Default)]
struct Marks {
    default: Option<Expr>,
    keeps_data: bool,
    live: bool,
    secret: bool,
    skip: bool,
}

pub(crate) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(&input.ident, "settings are a struct"));
    };
    if let Fields::Unnamed(fields) = &data.fields {
        return Err(Error::new_spanned(fields, "each setting needs a name"));
    }
    let marks = data
        .fields
        .iter()
        .map(marks_of)
        .collect::<Result<Vec<_>>>()?;
    let mut names = BTreeSet::new();
    for (field, marks) in data.fields.iter().zip(&marks) {
        let name = field.ident.as_ref().map(camel_case).unwrap_or_default();
        if !marks.skip && !names.insert(name.clone()) {
            let why = format!("two settings are written `{name}`");
            return Err(Error::new_spanned(&field.ident, why));
        }
    }
    let has_live = marks.iter().any(|marks| marks.live);
    let contract = contract_path()?;
    let support = quote!(#contract::support);

    let mut read = Vec::new();
    let mut read_as = Vec::new();
    let mut made = Vec::new();
    let mut secrets = Vec::new();
    let mut describe = Vec::new();
    let mut compare = Vec::new();
    for (field, marks) in data.fields.iter().zip(marks) {
        let Some(ident) = &field.ident else { continue };
        if marks.skip {
            made.push(quote!(#ident: ::std::default::Default::default()));
            continue;
        }
        let name = camel_case(ident);
        let ty = &field.ty;
        let description = doc_of(&field.attrs);
        let default = marks.default.as_ref().map(|value| match value {
            // A text is written as it is, for a `String` too.
            Expr::Lit(ExprLit {
                lit: Lit::Str(text),
                ..
            }) => quote!(<#ty as ::std::convert::From<&str>>::from(#text)),
            value => quote!(#value),
        });
        let (value, required, default_value) = match default {
            Some(default) => (
                quote!(reader.or_default::<#ty>(#name, || #default)),
                false,
                quote!({
                    let value: #ty = #default;
                    #support::default_value(&value)
                }),
            ),
            None if is_option(ty) => (
                quote!(reader.or_default::<#ty>(#name, ::std::default::Default::default)),
                false,
                quote!(::std::option::Option::None),
            ),
            None => (
                quote!(reader.required::<#ty>(#name)),
                true,
                quote!(::std::option::Option::None),
            ),
        };
        if marks.secret {
            secrets.push(quote_spanned!(ty.span()=> #support::is_secret::<#ty>();));
        }
        // No name of the author can be the same as this one.
        let variable = Ident::new(&format!("setting_{}", read.len()), Span::mixed_site());
        read.push(value);
        made.push(quote!(#ident: #variable));
        read_as.push(variable);
        let (change, loss) = match (marks.live, marks.keeps_data) {
            (true, _) => ("live", quote!(None)),
            (_, true) => ("runtime", quote!(Object)),
            _ => ("state", quote!(Data)),
        };
        describe.push(quote! {
            schema.setting::<#ty>(
                #support::SettingDescription {
                    name: #name,
                    description: #description,
                    required: #required,
                    change: #change,
                },
                #default_value,
            );
        });
        compare.push(quote! {
            if self.#ident != new.#ident {
                loss = ::std::cmp::Ord::max(loss, #contract::Loss::#loss);
            }
        });
    }

    let ident = &input.ident;
    let description = doc_of(&input.attrs);
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        #[automatically_derived]
        #[allow(unused_mut, unused_variables, irrefutable_let_patterns)]
        impl #impl_generics #contract::Settings for #ident #type_generics #where_clause {
            const HAS_LIVE: bool = #has_live;

            fn from_json(json: &#support::Value) -> #contract::Result<Self> {
                let mut reader = #support::SettingsReader::new(json)?;
                #(#secrets)*
                #(let #read_as = #read;)*
                let (#(::std::option::Option::Some(#read_as),)*) = (#(#read_as,)*) else {
                    return ::std::result::Result::Err(reader.refuse());
                };
                reader.finish()?;
                ::std::result::Result::Ok(Self { #(#made),* })
            }

            fn json_schema() -> #support::Value {
                let mut schema = #support::SettingsSchema::default();
                #(#describe)*
                schema.finish(#description)
            }

            fn marked_loss(&self, new: &Self) -> #contract::Loss {
                let mut loss = #contract::Loss::None;
                #(#compare)*
                loss
            }
        }
    })
}

fn marks_of(field: &Field) -> Result<Marks> {
    let mut marks = Marks::default();
    for attribute in &field.attrs {
        if !attribute.path().is_ident("setting") {
            continue;
        }
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("default") {
                marks.default = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("keeps_data") {
                marks.keeps_data = true;
            } else if meta.path.is_ident("live") {
                marks.live = true;
            } else if meta.path.is_ident("secret") {
                marks.secret = true;
            } else if meta.path.is_ident("skip") {
                marks.skip = true;
            } else {
                return Err(meta.error(
                    "the marks are `default = ..`, `keeps_data`, `live`, `secret` and `skip`",
                ));
            }
            Ok(())
        })?;
    }
    if marks.live && marks.keeps_data {
        return Err(Error::new_spanned(
            field,
            "`live` already keeps the data: write one of `live` and `keeps_data`",
        ));
    }
    if marks.skip && (marks.live || marks.keeps_data || marks.secret || marks.default.is_some()) {
        return Err(Error::new_spanned(
            field,
            "a field with `skip` is no setting, so it has no other mark",
        ));
    }
    Ok(marks)
}

/// Whether the type is written `Option<..>`.
fn is_option(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|last| last.ident == "Option"))
}

/// The text of the doc comments, one paragraph for each block of lines.
fn doc_of(attributes: &[Attribute]) -> String {
    let lines = attributes.iter().filter_map(|attribute| {
        let Meta::NameValue(meta) = &attribute.meta else {
            return None;
        };
        match &meta.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(text),
                ..
            }) if meta.path.is_ident("doc") => Some(text.value().trim().to_owned()),
            _ => None,
        }
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    let paragraphs = text.trim().split("\n\n");
    paragraphs
        .map(|paragraph| paragraph.replace('\n', " "))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `every_ms` is `everyMs`.
fn camel_case(ident: &Ident) -> String {
    let mut name = String::new();
    let mut capital = false;
    for letter in ident.unraw().to_string().chars() {
        if letter == '_' {
            capital = !name.is_empty();
        } else if capital {
            name.extend(letter.to_uppercase());
            capital = false;
        } else {
            name.push(letter);
        }
    }
    name
}
