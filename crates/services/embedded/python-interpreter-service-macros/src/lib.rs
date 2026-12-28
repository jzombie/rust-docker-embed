//! Thin wrapper over `docker_embed!` for the common embedded
//! Python declaration shape.
//!
//! Fields:
//! - `name`: asset struct to generate (required).
//! - `version`: CPython version string (required).
//! - `build`: python-build-standalone build date (required).
//! - `packages`: optional requirement strings, comma-joined
//!   into the `PYTHON_PACKAGES` build arg.
//! - `sha256`: optional SHA-256 of the CPython download,
//!   verified in the container before unpacking: either one
//!   64-hex-digit string (single-triple builds) or a
//!   per-triple map (`sha256: { "x86_64-unknown-linux-gnu":
//!   "<hex>", ... }`), since each triple's archive hashes
//!   differently.
//!
//! The expansion declares against the `container-python`
//! context that `prepare_python_container` materializes, with
//! a staging slot derived from the declaration:
//! `container-artifacts/python-<lowercased-name>-<version>-<build>[-<packages-digest>]/<triple>/`
//! (the digest suffix appears only when `packages` is
//! non-empty), and the triple from
//! `{{ env:OXDOCK_PYTHON_TRIPLE }}`.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::ext::IdentExt;
use syn::{Error, Ident, LitStr, Token, braced, bracketed, parse::Parse, parse::ParseStream};

struct EmbedPythonInput {
    name: Ident,
    version: LitStr,
    build: LitStr,
    packages: Vec<LitStr>,
    sha256: Option<Sha256Input>,
}

/// Validated `sha256` field value, normalized to lowercase
/// hex: one hash for single-triple builds, or one hash per
/// target triple (each triple's archive differs).
enum Sha256Input {
    Single(String),
    PerTriple(Vec<(String, String)>),
}

const NAME_FIELD: &str = "name";
const VERSION_FIELD: &str = "version";
const BUILD_FIELD: &str = "build";
const PACKAGES_FIELD: &str = "packages";
const SHA256_FIELD: &str = "sha256";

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

/// Characters allowed in one `packages` requirement:
/// strict PEP 508 name/version/extra tokens only. Shell
/// metacharacters (`;`, quotes, `$`, backticks, …) and
/// separators (`,` joins entries, whitespace would split
/// the unquoted `$PACKAGES` expansion in the Dockerfile)
/// are rejected at macro-expansion time.
fn check_package(value: &str, span: Span) -> syn::Result<()> {
    // A requirement must start alphanumeric: a leading `-`
    // would reach `uv pip install` as a CLI flag (entries
    // like `--extra-index-url=...` or `--system`), not a
    // package, whatever the Dockerfile does with `--`.
    let invalid = value.is_empty()
        || !value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        || value.chars().any(|c| {
            !(c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '.' | '_' | '-' | '[' | ']' | '=' | '!' | '<' | '>' | '~' | '+'
                ))
        });
    if invalid {
        return Err(err(
            span,
            format!(
                "embed_python! package `{value}` must be a single requirement starting with a letter or digit and using only [A-Za-z0-9._-[]=!<>~+] characters (no whitespace, commas, quotes, or shell metacharacters; entries are comma-joined, use pins or single bounds)"
            ),
        ));
    }
    Ok(())
}

/// Deterministic short digest (low 48 bits of FNV-1a 64,
/// rendered as exactly 12 hex digits) of a `packages` list,
/// so declarations sharing name/version/build but bundling
/// different wheels get disjoint staging slots instead of
/// overwriting each other's. The mask is what makes the
/// width fixed: `{hash:012x}` alone only zero-pads, so a
/// 64-bit hash would render 16 digits (12–15 when its top
/// bits happen to be zero).
fn packages_digest(packages: &[String]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in packages.join(",").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

/// Validate one SHA-256 hex digest and normalize it to
/// lowercase (the form `sha256sum -c` and the release
/// asset digests use).
fn check_sha256(value: &str, span: Span) -> syn::Result<String> {
    if value.len() != 64 || !value.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err(
            span,
            format!(
                "embed_python! `{SHA256_FIELD}` value `{value}` must be exactly 64 hexadecimal digits"
            ),
        ));
    }
    Ok(value.to_ascii_lowercase())
}

/// Validate one per-triple map key: the build-arg encoding
/// joins entries with commas and splits keys at the first
/// `=`, so neither may appear (nor whitespace or `/`).
fn check_triple_key(value: &str, span: Span) -> syn::Result<()> {
    let invalid = value.is_empty()
        || !value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        || value
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')));
    if invalid {
        return Err(err(
            span,
            format!(
                "embed_python! `{SHA256_FIELD}` triple key `{value}` must start alphanumeric and contain only [A-Za-z0-9._-]"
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
        let mut sha256: Option<Sha256Input> = None;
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
                SHA256_FIELD => {
                    if sha256.is_some() {
                        return Err(err(
                            field_span,
                            format!("duplicate `{SHA256_FIELD}` field in embed_python!"),
                        ));
                    }
                    sha256 = Some(if input.peek(LitStr) {
                        let lit: LitStr = input.parse()?;
                        Sha256Input::Single(check_sha256(&lit.value(), lit.span())?)
                    } else {
                        let content;
                        braced!(content in input);
                        let mut entries: Vec<(String, String)> = Vec::new();
                        while !content.is_empty() {
                            let triple: LitStr = content.parse()?;
                            check_triple_key(&triple.value(), triple.span())?;
                            content.parse::<Token![:]>()?;
                            let hash: LitStr = content.parse()?;
                            let hash = check_sha256(&hash.value(), hash.span())?;
                            if entries.iter().any(|(seen, _)| seen == &triple.value()) {
                                return Err(err(
                                    triple.span(),
                                    format!(
                                        "duplicate `{SHA256_FIELD}` entry for triple `{}` in embed_python!",
                                        triple.value()
                                    ),
                                ));
                            }
                            entries.push((triple.value(), hash));
                            if !content.is_empty() {
                                content.parse::<Token![,]>()?;
                            }
                        }
                        if entries.is_empty() {
                            return Err(err(
                                field_span,
                                format!(
                                    "embed_python! `{SHA256_FIELD}` map must name at least one triple"
                                ),
                            ));
                        }
                        Sha256Input::PerTriple(entries)
                    });
                }
                other => {
                    return Err(err(
                        field_span,
                        format!(
                            "unknown embed_python! field `{other}`: expected one of {NAME_FIELD}, {VERSION_FIELD}, {BUILD_FIELD}, {PACKAGES_FIELD}, {SHA256_FIELD}"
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
            sha256,
        })
    }
}

fn expand(input: EmbedPythonInput) -> TokenStream2 {
    let name = input.name;
    let version = input.version.value();
    let build = input.build.value();
    // Raw identifiers (`r#type`) lower-case to their
    // stripped spelling; the generated struct keeps the
    // raw ident via `#name` below.
    let name_lower = name.clone().unraw().to_string().to_lowercase();
    // Declarations with packages carry a digest of the
    // package list in their slot, so same-name/version/
    // build declarations bundling different wheels (say,
    // behind different features) never overwrite each
    // other's staging.
    let package_values: Vec<String> = input.packages.iter().map(|lit| lit.value()).collect();
    let slot = if package_values.is_empty() {
        format!("python-{name_lower}-{version}-{build}")
    } else {
        format!(
            "python-{name_lower}-{version}-{build}-{}",
            packages_digest(&package_values)
        )
    };
    let out_dir = LitStr::new(
        &format!("container-artifacts/{slot}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}"),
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
    // One hash rides `PYTHON_SHA256`; a per-triple map rides
    // `PYTHON_SHA256_MAP` (`triple=hash` comma-joined) and
    // the container selects the entry for its
    // `$PYTHON_TRIPLE` (failing when none matches), so
    // cross-triple builds each verify against their own
    // archive's digest.
    match &input.sha256 {
        Some(Sha256Input::Single(hash)) => {
            args.push(format!("PYTHON_SHA256={hash}"));
        }
        Some(Sha256Input::PerTriple(entries)) => {
            let joined = entries
                .iter()
                .map(|(triple, hash)| format!("{triple}={hash}"))
                .collect::<Vec<_>>()
                .join(",");
            args.push(format!("PYTHON_SHA256_MAP={joined}"));
        }
        None => {}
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
        let digest = packages_digest(&["orjson==3.13.0".to_string(), "msgpack==1.2.4".to_string()]);
        assert!(
            expanded.contains(&format!(
                "\"container-artifacts/python-py313-3.13.18-20261215-{digest}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}\""
            )),
            "out_dir slot derives from lowercased name/version/build plus packages digest: {expanded}"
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
        let web_slot = format!(
            "container-artifacts/python-py313web-3.13.18-20261215-{}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}",
            packages_digest(&["flask==3.1.0".to_string()])
        );
        let worker_slot = format!(
            "container-artifacts/python-py313worker-3.13.18-20261215-{}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}",
            packages_digest(&["requests==2.32.3".to_string()])
        );
        assert!(web.contains(web_slot.as_str()), "web slot: {web}");
        assert!(
            !web.contains(worker_slot.as_str()),
            "web must not use worker slot: {web}"
        );
        assert!(
            worker.contains(worker_slot.as_str()),
            "worker slot: {worker}"
        );
        assert!(
            !worker.contains(web_slot.as_str()),
            "worker must not use web slot: {worker}"
        );
    }

    #[test]
    fn same_name_declarations_with_different_packages_get_disjoint_slots() {
        // Feature-gated declarations sharing name/version/
        // build must not overwrite one staging slot.
        let flask = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"flask==3.1.0\"]",
        )
        .expect("flask declaration expands");
        let requests = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"requests==2.32.3\"]",
        )
        .expect("requests declaration expands");
        let flask_slot = format!(
            "python-py313-3.13.18-20261215-{}",
            packages_digest(&["flask==3.1.0".to_string()])
        );
        let requests_slot = format!(
            "python-py313-3.13.18-20261215-{}",
            packages_digest(&["requests==2.32.3".to_string()])
        );
        assert!(flask.contains(flask_slot.as_str()), "flask: {flask}");
        assert!(!flask.contains(requests_slot.as_str()), "flask: {flask}");
        assert!(
            requests.contains(requests_slot.as_str()),
            "requests: {requests}"
        );
        assert!(
            !requests.contains(flask_slot.as_str()),
            "requests: {requests}"
        );
    }

    #[test]
    fn raw_identifier_names_are_unrawed_in_the_slot() {
        let expanded = parse_expand("name: r#type, version: \"3.13.18\", build: \"20261215\"")
            .expect("raw-ident declaration expands");
        assert!(
            expanded.contains("python-type-3.13.18-20261215/"),
            "slot uses the unrawed name: {expanded}"
        );
        assert!(!expanded.contains("python-r#type"), "slot: {expanded}");
    }

    #[test]
    fn packages_digest_is_always_twelve_hex_digits() {
        // The masked format is fixed-width: no package list
        // (including the empty one) may render 13–16 digits.
        for packages in [
            Vec::<String>::new(),
            vec!["flask==3.1.0".to_string()],
            vec!["orjson==3.13.0".to_string(), "msgpack==1.2.4".to_string()],
            vec!["a-long-package-name==1.2.3.4.5".to_string()],
        ] {
            let digest = packages_digest(&packages);
            assert_eq!(digest.len(), 12, "{packages:?} -> {digest}");
            assert!(
                digest.chars().all(|c| c.is_ascii_hexdigit()),
                "{digest} is hex"
            );
        }
    }

    #[test]
    fn expands_single_and_per_triple_sha256() {
        let upper = "A".repeat(64);
        let lower = "a".repeat(64);
        let single = parse_expand(&format!(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", sha256: \"{upper}\""
        ))
        .expect("single sha256 expands");
        assert!(
            single.contains(&format!("\"PYTHON_SHA256={lower}\"")),
            "single hash emits normalized PYTHON_SHA256: {single}"
        );
        assert!(!single.contains("PYTHON_SHA256_MAP"), "{single}");

        let map = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             sha256: { \"x86_64-unknown-linux-gnu\": \"FF74EB4CBFEDF13968CB04545B4626BBCD1C05BF976F7DBAA625CB5143EF44B7\", \
             \"aarch64-apple-darwin\": \"d48c41b0e03bb060c3a87e18b00e4b1947671fb0286fa6c9066e1637f40c82c8\" }",
        )
        .expect("per-triple sha256 expands");
        assert!(
            map.contains(
                "\"PYTHON_SHA256_MAP=x86_64-unknown-linux-gnu=ff74eb4cbfedf13968cb04545b4626bbcd1c05bf976f7dbaa625cb5143ef44b7,aarch64-apple-darwin=d48c41b0e03bb060c3a87e18b00e4b1947671fb0286fa6c9066e1637f40c82c8\""
            ),
            "map emits comma-joined PYTHON_SHA256_MAP: {map}"
        );
    }

    #[test]
    fn rejects_bad_sha256_values() {
        for bad in ["abc", "", &"g".repeat(64), &"a".repeat(63)] {
            let source =
                format!("name: Py313, version: \"3.13.18\", build: \"20261215\", sha256: {bad:?}");
            let err = parse_expand(&source).expect_err("bad sha256 must fail");
            assert!(
                err.to_string().contains("exactly 64 hexadecimal"),
                "{source}: {err}"
            );
        }
        let bad_triple = parse_expand(&format!(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             sha256: {{ \"bad triple=1\": \"{}\" }}",
            "a".repeat(64)
        ))
        .expect_err("bad triple key must fail");
        assert!(
            bad_triple.to_string().contains("triple key"),
            "{bad_triple}"
        );
        let duplicate = parse_expand(&format!(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             sha256: {{ \"x86_64-unknown-linux-gnu\": \"{0}\", \"x86_64-unknown-linux-gnu\": \"{0}\" }}",
            "a".repeat(64)
        ))
        .expect_err("duplicate triple must fail");
        assert!(
            duplicate.to_string().contains("duplicate `sha256` entry"),
            "{duplicate}"
        );
        let empty =
            parse_expand("name: Py313, version: \"3.13.18\", build: \"20261215\", sha256: {}")
                .expect_err("empty sha256 map must fail");
        assert!(empty.to_string().contains("at least one triple"), "{empty}");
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
        assert!(comma.to_string().contains("shell metacharacters"));
        // Shell metacharacters a requirement never needs,
        // and leading-dash option injection (`-r…`, `--system`,
        // `--extra-index-url=…` would be uv flags, not packages).
        for bad in [
            "flask;rm",
            "flask\"x",
            "flask$x",
            "flask x",
            "flask`x`",
            "flask(x)",
            "-flask",
            "--system",
            "--extra-index-url=https://evil.example/simple",
            "-r/etc/passwd",
        ] {
            let source = format!(
                "name: Py313, version: \"3.13.18\", build: \"20261215\", packages: [{bad:?}]"
            );
            assert!(
                parse_expand(&source).is_err(),
                "package {bad:?} must be rejected"
            );
        }
        // PEP 508 extras/bounds stay accepted.
        assert!(
            parse_expand(
                "name: Py313, version: \"3.13.18\", build: \"20261215\", \
                 packages: [\"flask[async]>=3\", \"uvicorn~=0.34\"]"
            )
            .is_ok()
        );
        let duplicate =
            parse_expand("name: Py313, name: Py312, version: \"3.13.18\", build: \"20261215\"")
                .expect_err("duplicate name must fail");
        assert!(duplicate.to_string().contains("duplicate `name` field"));
    }
}
