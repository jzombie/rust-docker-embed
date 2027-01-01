#![doc = include_str!("../README.md")]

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
    exclude: Vec<LitStr>,
    exclude_seen: bool,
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
const EXCLUDE_FIELD: &str = "exclude";

/// Directory names excluded when `exclude` is omitted:
/// the universal dead weight every wheel ships and nothing
/// imports at runtime. An explicit `exclude` list (even
/// empty) replaces this default exactly: package-specific
/// paths like `torch/include` are never part of it.
const DEFAULT_EXCLUDE_DIRS: &[&str] = &["tests", "test", "__pycache__"];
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

/// Shape of one `exclude` entry: a literal
/// site-packages-relative path.
///
/// Form:
/// - Bare name (`tests`): directory at any depth.
/// - Path (`torch/include`): exact relative path.
/// - `./` prefix (`./pip`, `./six.py`): exact path,
///   prefix stripped before use.
///
/// Rules:
/// - Characters: `[A-Za-z0-9._/-]` only.
/// - No `*` globs: literal to `rm`, pattern to `find`.
/// - No segment starting with `-`.
/// - No empty, `.`, or `..` segment.
/// - No whitespace, commas, or shell metacharacters:
///   entries are comma-joined, then word-split.
fn check_exclude_entry(value: &str, span: Span) -> syn::Result<()> {
    let relative = value.strip_prefix("./").unwrap_or(value);
    let invalid = relative.is_empty()
        || relative.starts_with('/')
        || relative.ends_with('/')
        || relative
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')))
        || relative.split('/').any(|segment| {
            segment.is_empty() || segment == "." || segment == ".." || segment.starts_with('-')
        });
    if invalid {
        return Err(err(
            span,
            format!(
                "embed_python! exclude entry `{value}` must be a literal site-packages-relative path using only [A-Za-z0-9._/-] characters, with no `*` globs, no segments starting with `-`, no leading/trailing/doubled `/` (one exact `./` prefix is allowed), and no `.` or `..` segments (entries are comma-joined; no whitespace, commas, or shell metacharacters)"
            ),
        ));
    }
    Ok(())
}

/// Deterministic short digest (low 48 bits of FNV-1a 64,
/// rendered as exactly 12 hex digits) of `entries`:
///
/// - `packages`, in declared order (not sorted or
///   deduplicated)
/// - tagged `exclude_dirs:` / `exclude_paths:` entries,
///   canonicalized (sorted, deduplicated) by the caller
///   and omitted when empty
///
/// Declarations sharing name/version/build but bundling
/// different wheels or exclusions get disjoint staging
/// slots instead of overwriting each other's. The mask is
/// what makes the width fixed: `{hash:012x}` alone only
/// zero-pads, so a 64-bit hash would render 16 digits
/// (12-15 when its top bits happen to be zero).
fn slot_digest(entries: &[String]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in entries.join(",").bytes() {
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
        let mut exclude: Vec<LitStr> = Vec::new();
        let mut exclude_seen = false;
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
                EXCLUDE_FIELD => {
                    if exclude_seen {
                        return Err(err(
                            field_span,
                            format!("duplicate `{EXCLUDE_FIELD}` field in embed_python!"),
                        ));
                    }
                    exclude_seen = true;
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let lit: LitStr = content.parse()?;
                        check_exclude_entry(&lit.value(), lit.span())?;
                        exclude.push(lit);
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
                            "unknown embed_python! field `{other}`: expected one of {NAME_FIELD}, {VERSION_FIELD}, {BUILD_FIELD}, {PACKAGES_FIELD}, {EXCLUDE_FIELD}, {SHA256_FIELD}"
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
            exclude,
            exclude_seen,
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
    // Declarations with packages, or with a non-empty
    // effective `exclude` list, carry a digest of those
    // lists in their slot, so same-name/version/build
    // declarations bundling different wheels (say, behind
    // different features) never overwrite each other's
    // staging. Declarations with neither (no packages and
    // an explicit `exclude: []`) keep the historical
    // unsuffixed slot. Omitted `exclude` is non-empty by
    // default, so it always counts toward the digest.
    let package_values: Vec<String> = input.packages.iter().map(|lit| lit.value()).collect();
    // Omitted `exclude` falls back to the default directory
    // names; an explicit list (even empty) replaces it.
    let exclude_values: Vec<String> = if input.exclude_seen {
        input.exclude.iter().map(|lit| lit.value()).collect()
    } else {
        DEFAULT_EXCLUDE_DIRS.iter().map(|s| s.to_string()).collect()
    };
    // Partition mechanically on the declared entries:
    // bare names are directory names deleted at any depth;
    // entries with `/`, and exact `./`-prefixed entries
    // with the prefix stripped, are site-packages-relative
    // paths deleted exactly. Both lists are canonicalized
    // (sorted, deduplicated) before digesting and before
    // becoming build args, so entry order and repetition
    // in the declaration cannot change the slot or the
    // container cache key.
    let mut exclude_dirs: Vec<String> = exclude_values
        .iter()
        .filter(|entry| !entry.starts_with("./") && !entry.contains('/'))
        .cloned()
        .collect();
    let mut exclude_paths: Vec<String> = exclude_values
        .iter()
        .filter(|entry| entry.starts_with("./") || entry.contains('/'))
        .map(|entry| entry.strip_prefix("./").unwrap_or(entry).to_string())
        .collect();
    exclude_dirs.sort_unstable();
    exclude_dirs.dedup();
    exclude_paths.sort_unstable();
    exclude_paths.dedup();
    let slot = if package_values.is_empty() && exclude_dirs.is_empty() && exclude_paths.is_empty() {
        format!("python-{name_lower}-{version}-{build}")
    } else {
        let mut digest_input = package_values;
        if !exclude_dirs.is_empty() {
            digest_input.push(format!("exclude_dirs:{}", exclude_dirs.join(",")));
        }
        if !exclude_paths.is_empty() {
            digest_input.push(format!("exclude_paths:{}", exclude_paths.join(",")));
        }
        format!(
            "python-{name_lower}-{version}-{build}-{}",
            slot_digest(&digest_input)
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
    // The canonicalized exclude lists partitioned above
    // ride as the two prune build args.
    if !exclude_dirs.is_empty() {
        args.push(format!("PYTHON_EXCLUDE_DIRS={}", exclude_dirs.join(",")));
    }
    if !exclude_paths.is_empty() {
        args.push(format!("PYTHON_EXCLUDE_PATHS={}", exclude_paths.join(",")));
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

/// Declares an embedded CPython asset over
/// `docker_embed!`.
///
/// Required: `name`, `version`, `build`.
///
/// Optional: `packages`, `exclude`, `sha256`.
///
/// `exclude` (bundled things to leave out):
/// - Bare name: directory deleted at any depth under
///   site-packages.
/// - Path with `/`, or `./` prefix: exact
///   site-packages-relative path.
/// - Omitted: `["tests", "test", "__pycache__"]`.
/// - Explicit list replaces the default; `[]` disables.
///
/// Staging slot:
/// `container-artifacts/python-<lowercased-name>-<version>-<build>[-<digest>]/<triple>/`.
/// The digest suffix is omitted only with no packages
/// and `exclude: []`.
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
        let digest = slot_digest(&[
            "orjson==3.13.0".to_string(),
            "msgpack==1.2.4".to_string(),
            "exclude_dirs:__pycache__,test,tests".to_string(),
        ]);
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
        // No exclusions declared: the default directory
        // exclusions apply, and no paths.
        assert!(
            expanded.contains("\"PYTHON_EXCLUDE_DIRS=__pycache__,test,tests\""),
            "omitted exclude falls back to the default dirs (canonical order): {expanded}"
        );
        assert!(
            !expanded.contains("PYTHON_EXCLUDE_PATHS"),
            "default excludes no paths: {expanded}"
        );
    }

    #[test]
    fn explicit_empty_exclude_disables_the_default() {
        let expanded = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"flask==3.1.0\"], exclude: []",
        )
        .expect("empty exclude expands");
        assert!(
            !expanded.contains("PYTHON_EXCLUDE"),
            "explicit empty exclude emits no exclusion args: {expanded}"
        );
        let digest = slot_digest(&["flask==3.1.0".to_string()]);
        assert!(
            expanded.contains(&format!("python-py313-3.13.18-20261215-{digest}/")),
            "explicit empty exclude keeps the packages-only slot: {expanded}"
        );
    }

    #[test]
    fn expands_exclude_declarations_literally() {
        let expanded = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"mteb==2.28.22\"], \
             exclude: [\"tests\", \"test\", \"__pycache__\", \"torch/include\", \"./pip\", \"./six.py\"]",
        )
        .expect("valid exclude declaration expands");
        // Bare names (no `/`) are directory names matched at
        // any depth; entries with `/` are exact paths; a
        // `./` prefix is also exact (and stripped), which
        // is how only the top-level `pip` directory, or a
        // top-level file like `six.py`, is named. Both
        // lists ride canonicalized (sorted, deduplicated).
        assert!(
            expanded.contains("\"PYTHON_EXCLUDE_DIRS=__pycache__,test,tests\""),
            "bare exclude entries comma-join into DIRS: {expanded}"
        );
        assert!(
            expanded.contains("\"PYTHON_EXCLUDE_PATHS=pip,six.py,torch/include\""),
            "exact exclude entries comma-join into PATHS: {expanded}"
        );
        // The slot digest covers exclude too, so the same
        // declaration without exclusions stages elsewhere.
        let with_exclude = slot_digest(&[
            "mteb==2.28.22".to_string(),
            "exclude_dirs:__pycache__,test,tests".to_string(),
            "exclude_paths:pip,six.py,torch/include".to_string(),
        ]);
        assert!(
            expanded.contains(&format!("python-py313-3.13.18-20261215-{with_exclude}/")),
            "slot digest includes exclude entries: {expanded}"
        );
        let without_exclude = slot_digest(&["mteb==2.28.22".to_string()]);
        assert!(
            !expanded.contains(&format!("python-py313-3.13.18-20261215-{without_exclude}/")),
            "excluded declaration must not reuse the unexcluded slot: {expanded}"
        );
    }

    #[test]
    fn exclude_order_and_duplicates_do_not_change_the_slot() {
        // Same effective exclusions, declared in a different
        // order and with a repeat: identical expansion,
        // because both lists are canonicalized first.
        let a = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             exclude: [\"tests\", \"torch/include\", \"tests\"]",
        )
        .expect("first declaration expands");
        let b = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             exclude: [\"torch/include\", \"tests\"]",
        )
        .expect("second declaration expands");
        assert_eq!(a, b, "canonical exclusions expand identically");
        // A bare name and its exact `./` form are different
        // rules (any depth vs top level only) and must not
        // collapse onto one slot.
        let bare = parse_expand("name: P, version: \"1\", build: \"2\", exclude: [\"pip\"]")
            .expect("bare declaration expands");
        let exact = parse_expand("name: P, version: \"1\", build: \"2\", exclude: [\"./pip\"]")
            .expect("exact declaration expands");
        assert_ne!(bare, exact, "bare and exact pip must differ");
        assert!(bare.contains("\"PYTHON_EXCLUDE_DIRS=pip\""), "{bare}");
        assert!(exact.contains("\"PYTHON_EXCLUDE_PATHS=pip\""), "{exact}");
    }

    #[test]
    fn rejects_bad_exclude_entries_and_duplicates() {
        for bad in [
            // (declaration, why it must fail)
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"../evil\"]",
                "dot-dot segments escape site-packages",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"/abs\"]",
                "leading slash is not site-packages-relative",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a//b\"]",
                "doubled slash names an empty segment",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a,b\"]",
                "commas would split the joined build arg",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a;b\"]",
                "shell metacharacters are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"*\"]",
                "entries are literal names, not globs: `*` would be a find pattern for dirs and a literal filename for paths",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"*.pyc\"]",
                "glob patterns are rejected everywhere",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"torch/*\"]",
                "glob segments in paths are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"-bad\"]",
                "option-shaped segments are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a/-b\"]",
                "option-shaped path segments are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"./../evil\"]",
                "the exact prefix does not smuggle dot-dot segments",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"./\"]",
                "a bare exact prefix names nothing",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a/./b\"]",
                "dot segments inside a path are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"tests\"], exclude: [\"test\"]",
                "duplicate exclude field",
            ),
        ] {
            assert!(
                parse_expand(bad.0).is_err(),
                "{} must be rejected: {}",
                bad.1,
                bad.0
            );
        }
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
            slot_digest(&[
                "flask==3.1.0".to_string(),
                "exclude_dirs:__pycache__,test,tests".to_string()
            ])
        );
        let worker_slot = format!(
            "container-artifacts/python-py313worker-3.13.18-20261215-{}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}",
            slot_digest(&[
                "requests==2.32.3".to_string(),
                "exclude_dirs:__pycache__,test,tests".to_string()
            ])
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
            slot_digest(&[
                "flask==3.1.0".to_string(),
                "exclude_dirs:__pycache__,test,tests".to_string()
            ])
        );
        let requests_slot = format!(
            "python-py313-3.13.18-20261215-{}",
            slot_digest(&[
                "requests==2.32.3".to_string(),
                "exclude_dirs:__pycache__,test,tests".to_string()
            ])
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
            expanded.contains("python-type-3.13.18-20261215-"),
            "slot uses the unrawed name (plus the default-exclude digest): {expanded}"
        );
        assert!(!expanded.contains("python-r#type"), "slot: {expanded}");
    }

    #[test]
    fn slot_digest_is_always_twelve_hex_digits() {
        // The masked format is fixed-width: no package list
        // (including the empty one) may render 13-16 digits.
        for packages in [
            Vec::<String>::new(),
            vec!["flask==3.1.0".to_string()],
            vec!["orjson==3.13.0".to_string(), "msgpack==1.2.4".to_string()],
            vec!["a-long-package-name==1.2.3.4.5".to_string()],
        ] {
            let digest = slot_digest(&packages);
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

    /// Executes the Dockerfile prune block against synthetic
    /// trees. The block is extracted verbatim from the
    /// canonical Dockerfile (from the `PYTHON_EXCLUDE_*`
    /// guard to the final tar packing line), so the test
    /// cannot drift from what the container runs: renaming
    /// or reshaping the block in the Dockerfile breaks the
    /// extraction loudly instead of testing a stale copy.
    #[cfg(unix)]
    #[test]
    fn dockerfile_prune_block_executes_against_a_tree() {
        use std::fs;
        use std::path::{Path, PathBuf};
        use std::process::Command;

        let dockerfile = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../python-interpreter-service/embedded-app/Dockerfile"),
        )
        .expect("canonical Dockerfile readable");
        let start = dockerfile
            .find("if [ -n \"$PYTHON_EXCLUDE_DIRS$PYTHON_EXCLUDE_PATHS\" ]")
            .expect("prune block start in Dockerfile");
        let rest = &dockerfile[start..];
        let end = rest
            .find("&& (cd /src/python")
            .expect("prune block end in Dockerfile");
        // Extraction:
        // - Slice: `PYTHON_EXCLUDE_*` guard to
        //   `&& (cd /src/python`.
        // - Trim: trailing whitespace, then the single
        //   trailing `\` continuation.
        // - Assert: no `#` comment lines in the slice
        //   (Docker strips those before `/bin/sh -c`).
        // - Run: untouched `\`-continued text, so the
        //   `&&` chain propagates failures exactly as in
        //   the container.
        let mut script = rest[..end].trim_end().to_string();
        if let Some(stripped) = script.strip_suffix('\\') {
            script = stripped.trim_end().to_string();
        }
        assert!(
            !script
                .lines()
                .any(|line| line.trim_start().starts_with('#')),
            "prune block must contain no comment lines"
        );

        fn write_file(path: &Path) {
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdirs");
            fs::write(path, b"x").expect("write file");
        }
        fn run_prune(
            script: &str,
            site_packages: &Path,
            dirs: &str,
            paths: &str,
        ) -> std::process::ExitStatus {
            Command::new("sh")
                .arg("-c")
                .arg(script)
                .env("SITE_PACKAGES", site_packages)
                .env("PYTHON_EXCLUDE_DIRS", dirs)
                .env("PYTHON_EXCLUDE_PATHS", paths)
                .status()
                .expect("sh runs the prune block")
        }
        fn site_packages(root: &Path) -> PathBuf {
            root.join("python/lib/python3.13/site-packages")
        }
        fn fresh_root(label: &str) -> PathBuf {
            // Canonicalized so no component of the path is
            // itself a symlink (macOS temp dirs sit behind
            // the /var symlink), which the prune block's
            // ancestor walk would rightly reject.
            let root = fs::canonicalize(std::env::temp_dir())
                .expect("temp dir")
                .join(format!(
                    "embed-python-prune-test-{}-{label}",
                    std::process::id()
                ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("fresh root");
            root
        }

        // Recursive dirs pruning: matching directories at
        // depth 1 and deeper go; regular files that merely
        // share the basename stay.
        let root = fresh_root("dirs");
        let sp = site_packages(&root);
        write_file(&sp.join("tests/top.py"));
        write_file(&sp.join("pkg/tests/nested.py"));
        write_file(&sp.join("pkg/__pycache__/x.pyc"));
        write_file(&sp.join("other/tests"));
        write_file(&sp.join("__pycache__"));
        let status = run_prune(&script, &sp, "tests,__pycache__", "");
        assert!(status.success(), "dirs prune succeeds");
        assert!(!sp.join("tests").exists(), "top-level tests dir pruned");
        assert!(!sp.join("pkg/tests").exists(), "nested tests dir pruned");
        assert!(
            !sp.join("pkg/__pycache__").exists(),
            "nested __pycache__ dir pruned"
        );
        assert!(
            sp.join("other/tests").is_file(),
            "regular file named tests preserved"
        );
        assert!(
            sp.join("__pycache__").is_file(),
            "regular file named __pycache__ preserved"
        );
        let _ = fs::remove_dir_all(&root);

        // Exact paths: top-level file, top-level directory
        // only (nested namesake survives), nested path.
        let root = fresh_root("paths");
        let sp = site_packages(&root);
        write_file(&sp.join("six.py"));
        write_file(&sp.join("pip/__init__.py"));
        write_file(&sp.join("foo/pip/x.py"));
        write_file(&sp.join("torch/include/h.h"));
        write_file(&sp.join("torch/lib.so"));
        let status = run_prune(&script, &sp, "", "six.py,pip,torch/include");
        assert!(status.success(), "paths prune succeeds");
        assert!(!sp.join("six.py").exists(), "top-level file removed");
        assert!(!sp.join("pip").exists(), "top-level pip directory removed");
        assert!(
            sp.join("foo/pip/x.py").is_file(),
            "nested pip directory preserved"
        );
        assert!(!sp.join("torch/include").exists(), "nested path removed");
        assert!(sp.join("torch/lib.so").is_file(), "sibling file preserved");
        let _ = fs::remove_dir_all(&root);

        // A path crossing an intermediate symlink aborts
        // non-zero and leaves the symlink target intact.
        let root = fresh_root("symlink-path");
        let sp = site_packages(&root);
        let outside = root.join("outside");
        write_file(&sp.join("keep.py"));
        write_file(&outside.join("evil/keep.txt"));
        std::os::unix::fs::symlink(&outside, sp.join("linkdir")).expect("symlink");
        let status = run_prune(&script, &sp, "", "linkdir/evil");
        assert!(!status.success(), "symlink-crossing path must abort");
        assert!(
            outside.join("evil/keep.txt").is_file(),
            "symlink target intact"
        );
        let _ = fs::remove_dir_all(&root);

        // A symlinked ancestor of site-packages itself also
        // aborts (find would otherwise silently skip the
        // whole dirs prune, and rm would delete through it).
        // Paths are empty here: also covers failure
        // propagation, so a later empty `if` cannot mask
        // this exit status.
        let root = fresh_root("symlink-ancestor");
        let real = root.join("real/python3.13");
        let real_sp = real.join("site-packages");
        write_file(&real_sp.join("tests/f.py"));
        let lib = root.join("python/lib");
        fs::create_dir_all(&lib).expect("lib dir");
        std::os::unix::fs::symlink(&real, lib.join("python3.13")).expect("ancestor symlink");
        let sp = site_packages(&root);
        let status = run_prune(&script, &sp, "tests", "");
        assert!(!status.success(), "symlinked ancestor must abort");
        assert!(
            real_sp.join("tests/f.py").is_file(),
            "prune target behind ancestor symlink intact"
        );
        let _ = fs::remove_dir_all(&root);

        // Dangling symlink at site-packages itself: a
        // `-d`-only guard would skip pruning silently, so
        // the `-L` arm must enter the walk and abort.
        let root = fresh_root("dangling");
        let sp = site_packages(&root);
        fs::create_dir_all(sp.parent().expect("parent")).expect("mkdirs");
        std::os::unix::fs::symlink(root.join("no-such-target"), &sp).expect("dangling symlink");
        let status = run_prune(&script, &sp, "tests", "");
        assert!(
            !status.success(),
            "dangling site-packages symlink must abort"
        );
        assert!(sp.is_symlink(), "dangling symlink left in place");
        let _ = fs::remove_dir_all(&root);

        // Stdlib-only shape: no packages installed and no
        // site-packages at all. The guard skips pruning and
        // the block still succeeds.
        let root = fresh_root("missing");
        let sp = site_packages(&root);
        let status = run_prune(&script, &sp, "tests,test,__pycache__", "");
        assert!(status.success(), "missing site-packages is skipped");
        let _ = fs::remove_dir_all(&root);
    }
}
