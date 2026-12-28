//! Thin wrapper over `docker_embed!` for the common embedded
//! Python declaration shape.
//!
//! Fields:
//! - `name`: asset struct to generate (required).
//! - `version`: CPython version string (required).
//! - `build`: python-build-standalone build date (required).
//! - `packages`: optional requirement strings, comma-joined
//!   into the `PYTHON_PACKAGES` build arg.
//!
//! The expansion declares against the `container-python`
//! context that `prepare_python_container` materializes, with
//! a staging slot derived from the declaration:
//! `container-artifacts/python-<lowercased-name>-<version>-<build>/<triple>/`,
//! and the triple from `{{ env:OXDOCK_PYTHON_TRIPLE }}`.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{Error, Ident, LitStr, Token, bracketed, parse::Parse, parse::ParseStream};

struct EmbedPythonInput {
    name: Ident,
    version: LitStr,
    build: LitStr,
    packages: Vec<LitStr>,
}

const NAME_FIELD: &str = "name";
const VERSION_FIELD: &str = "version";
const BUILD_FIELD: &str = "build";
const PACKAGES_FIELD: &str = "packages";

fn err(span: Span, message: impl Into<String>) -> Error {
    Error::new(span, message.into())
}

fn check_path_token(value: &str, span: Span, field: &str) -> syn::Result<()> {
    let invalid = value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || c == '{' || c == '}');
    if invalid {
        return Err(err(
            span,
            format!(
                "embed_python! `{field}` value `{value}` must be non-empty and contain no whitespace, `/`, or braces"
            ),
        ));
    }
    Ok(())
}

fn check_package(value: &str, span: Span) -> syn::Result<()> {
    let invalid = value.is_empty() || value.chars().any(|c| c.is_whitespace() || c == ',');
    if invalid {
        return Err(err(
            span,
            format!(
                "embed_python! package `{value}` must be a single requirement with no whitespace or commas (entries are comma-joined; use pins or single bounds)"
            ),
        ));
    }
    Ok(())
}

impl Parse for EmbedPythonInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let macro_span = Span::call_site();
        let mut name: Option<Ident> = None;
        let mut version: Option<LitStr> = None;
        let mut build: Option<LitStr> = None;
        let mut packages: Vec<LitStr> = Vec::new();
        let mut packages_seen = false;
        while !input.is_empty() {
            let field: Ident = input.parse()?;
            let field_span = field.span();
            input.parse::<Token![:]>()?;
            match field.to_string().as_str() {
                NAME_FIELD => {
                    if name.is_some() {
                        return Err(err(
                            field_span,
                            format!("duplicate `{NAME_FIELD}` field in embed_python!"),
                        ));
                    }
                    name = Some(input.parse()?);
                }
                VERSION_FIELD => {
                    if version.is_some() {
                        return Err(err(
                            field_span,
                            format!("duplicate `{VERSION_FIELD}` field in embed_python!"),
                        ));
                    }
                    let lit: LitStr = input.parse()?;
                    check_path_token(&lit.value(), lit.span(), VERSION_FIELD)?;
                    version = Some(lit);
                }
                BUILD_FIELD => {
                    if build.is_some() {
                        return Err(err(
                            field_span,
                            format!("duplicate `{BUILD_FIELD}` field in embed_python!"),
                        ));
                    }
                    let lit: LitStr = input.parse()?;
                    check_path_token(&lit.value(), lit.span(), BUILD_FIELD)?;
                    build = Some(lit);
                }
                PACKAGES_FIELD => {
                    if packages_seen {
                        return Err(err(
                            field_span,
                            format!("duplicate `{PACKAGES_FIELD}` field in embed_python!"),
                        ));
                    }
                    packages_seen = true;
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let lit: LitStr = content.parse()?;
                        check_package(&lit.value(), lit.span())?;
                        packages.push(lit);
                        if !content.is_empty() {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                other => {
                    return Err(err(
                        field_span,
                        format!(
                            "unknown embed_python! field `{other}`: expected one of {NAME_FIELD}, {VERSION_FIELD}, {BUILD_FIELD}, {PACKAGES_FIELD}"
                        ),
                    ));
                }
            }
            let _ = input.parse::<Token![,]>().ok();
        }
        let name = name.ok_or_else(|| {
            err(
                macro_span,
                format!("embed_python! requires a `{NAME_FIELD}` field"),
            )
        })?;
        let version = version.ok_or_else(|| {
            err(
                macro_span,
                format!("embed_python! requires a `{VERSION_FIELD}` field"),
            )
        })?;
        let build = build.ok_or_else(|| {
            err(
                macro_span,
                format!("embed_python! requires a `{BUILD_FIELD}` field"),
            )
        })?;
        Ok(Self {
            name,
            version,
            build,
            packages,
        })
    }
}

fn expand(input: EmbedPythonInput) -> TokenStream2 {
    let name = input.name;
    let version = input.version.value();
    let build = input.build.value();
    let name_lower = name.to_string().to_lowercase();
    let out_dir = LitStr::new(
        &format!(
            "container-artifacts/python-{name_lower}-{version}-{build}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}"
        ),
        Span::call_site(),
    );
    let mut args = vec![
        format!("PYTHON_VERSION={version}"),
        format!("PYTHON_BUILD={build}"),
        "PYTHON_TRIPLE={{ env:OXDOCK_PYTHON_TRIPLE }}".to_string(),
    ];
    if !input.packages.is_empty() {
        let joined = input
            .packages
            .iter()
            .map(|lit| lit.value())
            .collect::<Vec<_>>()
            .join(",");
        args.push(format!("PYTHON_PACKAGES={joined}"));
    }
    let arg_lits: Vec<LitStr> = args
        .iter()
        .map(|arg| LitStr::new(arg, Span::call_site()))
        .collect();
    quote! {
        ::docker_embed::docker_embed! {
            name: #name,
            context: "container-python",
            dest: "dist",
            out_dir: #out_dir,
            build_args: [#(#arg_lits),*],
            inherit_env: [OXDOCK_PYTHON_TRIPLE],
        }
    }
}

#[proc_macro]
pub fn embed_python(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as EmbedPythonInput);
    expand(input).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_expand(source: &str) -> syn::Result<String> {
        let tokens: TokenStream2 = source.parse().expect("test source parses as tokens");
        let input: EmbedPythonInput = syn::parse2(tokens)?;
        Ok(expand(input).to_string())
    }

    #[test]
    fn expands_full_declaration() {
        let expanded = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"orjson==3.13.0\", \"msgpack==1.2.4\"]",
        )
        .expect("valid input expands");
        assert!(expanded.contains(":: docker_embed :: docker_embed"));
        assert!(expanded.contains("\"container-python\""));
        assert!(
            expanded.contains(
                "\"container-artifacts/python-py313-3.13.18-20261215/{{ env:OXDOCK_PYTHON_TRIPLE }}\""
            ),
            "out_dir slot derives from lowercased name/version/build: {expanded}"
        );
        assert!(expanded.contains("\"PYTHON_VERSION=3.13.18\""));
        assert!(expanded.contains("\"PYTHON_BUILD=20261215\""));
        assert!(expanded.contains("\"PYTHON_TRIPLE={{ env:OXDOCK_PYTHON_TRIPLE }}\""));
        assert!(
            expanded.contains("\"PYTHON_PACKAGES=orjson==3.13.0,msgpack==1.2.4\""),
            "packages comma-join into one build arg: {expanded}"
        );
        assert!(expanded.contains("[OXDOCK_PYTHON_TRIPLE]"));
    }

    #[test]
    fn same_version_declarations_get_disjoint_slots() {
        let web = parse_expand(
            "name: Py313Web, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"flask==3.1.0\"]",
        )
        .expect("web declaration expands");
        let worker = parse_expand(
            "name: Py313Worker, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"requests==2.32.3\"]",
        )
        .expect("worker declaration expands");
        let web_slot =
            "container-artifacts/python-py313web-3.13.18-20261215/{{ env:OXDOCK_PYTHON_TRIPLE }}";
        let worker_slot = "container-artifacts/python-py313worker-3.13.18-20261215/{{ env:OXDOCK_PYTHON_TRIPLE }}";
        assert!(web.contains(web_slot), "web slot: {web}");
        assert!(
            !web.contains(worker_slot),
            "web must not use worker slot: {web}"
        );
        assert!(worker.contains(worker_slot), "worker slot: {worker}");
        assert!(
            !worker.contains(web_slot),
            "worker must not use web slot: {worker}"
        );
    }

    #[test]
    fn omits_packages_arg_when_absent() {
        let expanded = parse_expand("name: Py313, version: \"3.13.18\", build: \"20261215\"")
            .expect("valid input expands");
        assert!(!expanded.contains("PYTHON_PACKAGES"), "{expanded}");
    }

    #[test]
    fn rejects_missing_and_unknown_fields() {
        let missing = parse_expand("name: Py313, build: \"20261215\"")
            .expect_err("missing version must fail");
        assert!(missing.to_string().contains("requires a `version` field"));
        let unknown =
            parse_expand("name: Py313, version: \"3.13.18\", build: \"20261215\", bogus: 1")
                .expect_err("unknown field must fail");
        assert!(
            unknown
                .to_string()
                .contains("unknown embed_python! field `bogus`")
        );
    }

    #[test]
    fn rejects_bad_packages_and_duplicates() {
        let comma = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"flask>=3,<4\"]",
        )
        .expect_err("comma inside a requirement must fail");
        assert!(comma.to_string().contains("no whitespace or commas"));
        let duplicate =
            parse_expand("name: Py313, name: Py312, version: \"3.13.18\", build: \"20261215\"")
                .expect_err("duplicate name must fail");
        assert!(duplicate.to_string().contains("duplicate `name` field"));
    }
}
