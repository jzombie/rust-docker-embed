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
    test_packages: Vec<LitStr>,
    test_exclude: Vec<LitStr>,
    test_exclude_seen: bool,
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
const TEST_PACKAGES_FIELD: &str = "test_packages";
const TEST_EXCLUDE_FIELD: &str = "test_exclude";

/// Digest marker distinguishing the test-variant slot from
/// a release slot with identical effective lists.
const TEST_VARIANT_MARKER: &str = "variant:test";

/// Glob patterns excluded when `exclude` is omitted: the
/// universal dead weight every wheel ships and nothing
/// imports at runtime. An explicit `exclude` list (even
/// empty) replaces this default exactly: package-specific
/// patterns like `torch/include` are never part of it.
const DEFAULT_EXCLUDE_PATTERNS: &[&str] = &["**/tests", "**/test", "**/__pycache__"];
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

/// Shape of one `exclude` entry: a site-packages-relative
/// glob pattern. One rule for every entry, no sigils:
///
/// - Anchored at site-packages: `pip` matches only the
///   top-level `pip`, `torch/include` only that path.
/// - `**` as a whole segment matches any depth below
///   site-packages: `**/tests` removes every `tests`
///   directory (and file) at any depth, `torch/**`
///   everything under `torch`.
/// - `*`, `?`, and `[...]` classes work as in standard
///   globs: `pip-*.dist-info`, `*.pyc`.
///
/// Rules:
/// - Characters: `[A-Za-z0-9._/*?[]!+@-]` only.
/// - No leading/trailing/doubled `/`; no `.` or `..`
///   segment (no escape out of site-packages, no `./`
///   prefixes: write `pip`, not `./pip`).
/// - `**` only as a whole segment, never inside one
///   (`a**b` is rejected).
/// - `[...]` classes balanced and non-empty.
/// - No whitespace, commas, or shell metacharacters:
///   entries are comma-joined into one build arg.
fn check_exclude_entry(value: &str, span: Span) -> syn::Result<()> {
    let mut bad_segment = false;
    for segment in value.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            bad_segment = true;
        }
        if segment.contains("**") && segment != "**" {
            bad_segment = true;
        }
        // Bracket classes must balance and be non-empty
        // (`[!...]` negation still needs content after `!`).
        let mut in_class = false;
        let mut class_has_content = false;
        let mut class_after_bang = false;
        for c in segment.chars() {
            match c {
                '[' if !in_class => {
                    in_class = true;
                    class_has_content = false;
                    class_after_bang = false;
                }
                '[' => bad_segment = true,
                '!' if in_class && !class_has_content && !class_after_bang => {
                    class_after_bang = true;
                }
                ']' if in_class => {
                    if !class_has_content {
                        bad_segment = true;
                    }
                    in_class = false;
                }
                ']' => bad_segment = true,
                _ => {
                    if in_class {
                        class_has_content = true;
                    }
                }
            }
        }
        if in_class {
            bad_segment = true;
        }
    }
    let invalid = value.is_empty()
        || value.starts_with('/')
        || value.ends_with('/')
        || bad_segment
        || value.chars().any(|c| {
            !(c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '.' | '_' | '-' | '/' | '*' | '?' | '[' | ']' | '!' | '+' | '@'
                ))
        });
    if invalid {
        return Err(err(
            span,
            format!(
                "embed_python! exclude entry `{value}` must be a site-packages-relative glob using only [A-Za-z0-9._/*?[]!+@-] characters, with no leading/trailing/doubled `/`, no `.` or `..` segments, no `**` inside a segment (use `**` as a whole segment for any depth, e.g. `**/tests`; a bare `pip` matches only the top level), balanced non-empty `[...]` classes, and no whitespace or commas (entries are comma-joined)"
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
/// - a tagged `exclude:` entry holding the canonicalized
///   (sorted, deduplicated) glob patterns, omitted when
///   the effective list is empty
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
        let mut test_packages: Vec<LitStr> = Vec::new();
        let mut test_packages_seen = false;
        let mut test_exclude: Vec<LitStr> = Vec::new();
        let mut test_exclude_seen = false;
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
                TEST_PACKAGES_FIELD => {
                    if test_packages_seen {
                        return Err(err(
                            field_span,
                            format!("duplicate `{TEST_PACKAGES_FIELD}` field in embed_python!"),
                        ));
                    }
                    test_packages_seen = true;
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let lit: LitStr = content.parse()?;
                        check_package(&lit.value(), lit.span())?;
                        test_packages.push(lit);
                        if !content.is_empty() {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                TEST_EXCLUDE_FIELD => {
                    if test_exclude_seen {
                        return Err(err(
                            field_span,
                            format!("duplicate `{TEST_EXCLUDE_FIELD}` field in embed_python!"),
                        ));
                    }
                    test_exclude_seen = true;
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let lit: LitStr = content.parse()?;
                        check_exclude_entry(&lit.value(), lit.span())?;
                        test_exclude.push(lit);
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
                            "unknown embed_python! field `{other}`: expected one of {NAME_FIELD}, {VERSION_FIELD}, {BUILD_FIELD}, {PACKAGES_FIELD}, {EXCLUDE_FIELD}, {TEST_PACKAGES_FIELD}, {TEST_EXCLUDE_FIELD}, {SHA256_FIELD}"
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
            test_packages,
            test_exclude,
            test_exclude_seen,
            sha256,
        })
    }
}

/// Staging slot for one variant. The digest covers the
/// packages, the canonicalized exclusions, and (for the
/// test variant) a marker, so variants never overwrite
/// each other's staging. A declaration with no packages,
/// no exclusions, and no variant marker keeps the
/// historical unsuffixed slot.
fn slot_for(
    name_lower: &str,
    version: &str,
    build: &str,
    package_values: &[String],
    exclude_patterns: &[String],
    variant_marker: Option<&str>,
) -> String {
    if package_values.is_empty() && exclude_patterns.is_empty() && variant_marker.is_none() {
        format!("python-{name_lower}-{version}-{build}")
    } else {
        let mut digest_input: Vec<String> = package_values.to_vec();
        if !exclude_patterns.is_empty() {
            digest_input.push(format!("exclude:{}", exclude_patterns.join(",")));
        }
        if let Some(marker) = variant_marker {
            digest_input.push(marker.to_string());
        }
        format!(
            "python-{name_lower}-{version}-{build}-{}",
            slot_digest(&digest_input)
        )
    }
}

/// Build args for one variant: version/build/triple, the
/// comma-joined packages and exclusions when non-empty,
/// and the optional CPython hashes. The canonicalized
/// exclude patterns ride as the single prune build arg
/// (comma-joined; patterns contain no commas by
/// validation). One hash rides `PYTHON_SHA256`; a
/// per-triple map rides `PYTHON_SHA256_MAP`
/// (`triple=hash` comma-joined) and the container selects
/// the entry for its `$PYTHON_TRIPLE` (failing when none
/// matches), so cross-triple builds each verify against
/// their own archive's digest.
fn variant_args(
    version: &str,
    build: &str,
    package_values: &[String],
    exclude_patterns: &[String],
    sha256: &Option<Sha256Input>,
) -> Vec<String> {
    let mut args = vec![
        format!("PYTHON_VERSION={version}"),
        format!("PYTHON_BUILD={build}"),
        "PYTHON_TRIPLE={{ env:OXDOCK_PYTHON_TRIPLE }}".to_string(),
    ];
    if !package_values.is_empty() {
        args.push(format!("PYTHON_PACKAGES={}", package_values.join(",")));
    }
    if !exclude_patterns.is_empty() {
        args.push(format!("PYTHON_EXCLUDE={}", exclude_patterns.join(",")));
    }
    match sha256 {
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
    args
}

/// One `docker_embed!` block for a variant slot.
fn docker_embed_block(name: &Ident, slot: &str, args: &[String]) -> TokenStream2 {
    let out_dir = LitStr::new(
        &format!("container-artifacts/{slot}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}"),
        Span::call_site(),
    );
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
    // Omitted `exclude` falls back to the default glob
    // patterns; an explicit list (even empty) replaces it.
    let mut exclude_patterns: Vec<String> = if input.exclude_seen {
        input.exclude.iter().map(|lit| lit.value()).collect()
    } else {
        DEFAULT_EXCLUDE_PATTERNS
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    // Canonicalized (sorted, deduplicated) before digesting
    // and before becoming the build arg, so entry order and
    // repetition in the declaration cannot change the slot
    // or the container cache key.
    exclude_patterns.sort_unstable();
    exclude_patterns.dedup();
    let slot = slot_for(
        &name_lower,
        &version,
        &build,
        &package_values,
        &exclude_patterns,
        None,
    );
    let release_args = variant_args(
        &version,
        &build,
        &package_values,
        &exclude_patterns,
        &input.sha256,
    );
    let release_block = docker_embed_block(&name, &slot, &release_args);
    let has_test_variant = input.test_exclude_seen || !input.test_packages.is_empty();
    if !has_test_variant {
        return release_block;
    }
    // Test variant: `test_packages` extend the release
    // packages and `test_exclude` replaces the release
    // exclusions (omitted: the release list applies). The
    // variant marker keeps its slot distinct even when the
    // effective lists happen to match the release ones.
    // Twin cfg-gated blocks: only the active branch
    // expands, so only its staging slot is ever built or
    // embedded (debug builds and test harnesses get the
    // test bundle; release builds stay slim).
    let mut test_package_values = package_values;
    test_package_values.extend(input.test_packages.iter().map(|lit| lit.value()));
    let mut test_exclude_patterns: Vec<String> = if input.test_exclude_seen {
        input.test_exclude.iter().map(|lit| lit.value()).collect()
    } else {
        exclude_patterns.clone()
    };
    test_exclude_patterns.sort_unstable();
    test_exclude_patterns.dedup();
    let test_slot = slot_for(
        &name_lower,
        &version,
        &build,
        &test_package_values,
        &test_exclude_patterns,
        Some(TEST_VARIANT_MARKER),
    );
    let test_args = variant_args(
        &version,
        &build,
        &test_package_values,
        &test_exclude_patterns,
        &input.sha256,
    );
    let test_block = docker_embed_block(&name, &test_slot, &test_args);
    quote! {
        #[cfg(not(any(test, debug_assertions)))]
        #release_block
        #[cfg(any(test, debug_assertions))]
        #test_block
    }
}

/// Declares an embedded CPython asset over
/// `docker_embed!`.
///
/// Required: `name`, `version`, `build`.
///
/// Optional: `packages`, `exclude`, `sha256`, and the
/// test-variant pair `test_packages`, `test_exclude`.
///
/// `exclude` (bundled things to leave out):
/// site-packages-relative glob patterns, one rule for all:
/// anchored at site-packages, so `pip` is top-level only
/// and `**/tests` matches at any depth. `*`, `?`, and
/// `[...]` work as in standard globs.
/// - Omitted: `["**/tests", "**/test", "**/__pycache__"]`.
/// - Explicit list replaces the default; `[]` disables.
///
/// Test variant: when `test_packages` is non-empty or
/// `test_exclude` is present, a second declaration is
/// emitted for `cfg(any(test, debug_assertions))` builds
/// beside the release one for all other builds. Only the
/// active branch expands, so only its slot is built.
/// `test_packages` entries (same rules as `packages`) are
/// appended to the release packages; `test_exclude`
/// entries (same rules as `exclude`) replace the release
/// exclusions, and `test_exclude: []` disables them. When
/// `test_exclude` is omitted, the release exclusions
/// apply to the test variant too. The variant marker in
/// its slot digest keeps the slots distinct even when the
/// effective lists match. Typical use: keep tests
/// directories plus a test runner (pytest) out of release
/// binaries while `cargo test` bundles them.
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
            "exclude:**/__pycache__,**/test,**/tests".to_string(),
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
            expanded.contains("\"PYTHON_EXCLUDE=**/__pycache__,**/test,**/tests\""),
            "omitted exclude falls back to the default globs (canonical order): {expanded}"
        );
        assert!(
            !expanded.contains("PYTHON_EXCLUDE_DIRS") && !expanded.contains("PYTHON_EXCLUDE_PATHS"),
            "the split exclude args are gone: {expanded}"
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
            !expanded.contains("PYTHON_EXCLUDE="),
            "explicit empty exclude emits no exclusion arg: {expanded}"
        );
        let digest = slot_digest(&["flask==3.1.0".to_string()]);
        assert!(
            expanded.contains(&format!("python-py313-3.13.18-20261215-{digest}/")),
            "explicit empty exclude keeps the packages-only slot: {expanded}"
        );
    }

    #[test]
    fn expands_exclude_globs() {
        let expanded = parse_expand(
            "name: Py313, version: \"3.13.18\", build: \"20261215\", \
             packages: [\"mteb==2.28.22\"], \
             exclude: [\"**/tests\", \"**/test\", \"**/__pycache__\", \"torch/include\", \"pip\", \"pip-*.dist-info\", \"six.py\"]",
        )
        .expect("valid exclude declaration expands");
        // One rule: every entry is a site-packages-relative
        // glob. `**/` segments match at any depth, bare `pip`
        // only the top level, `pip-*.dist-info` the metadata
        // dir of whatever pip version bundled. The single
        // list rides canonicalized (sorted, deduplicated).
        let joined = "**/__pycache__,**/test,**/tests,pip,pip-*.dist-info,six.py,torch/include";
        assert!(
            expanded.contains(&format!("\"PYTHON_EXCLUDE={joined}\"")),
            "exclude globs comma-join into one build arg: {expanded}"
        );
        // The slot digest covers exclude too, so the same
        // declaration without exclusions stages elsewhere.
        let with_exclude = slot_digest(&["mteb==2.28.22".to_string(), format!("exclude:{joined}")]);
        assert!(
            expanded.contains(&format!("python-py313-3.13.18-20261215-{with_exclude}/")),
            "slot digest includes exclude patterns: {expanded}"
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
        // because the list is canonicalized first.
        let a = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             exclude: [\"**/tests\", \"torch/include\", \"**/tests\"]",
        )
        .expect("first declaration expands");
        let b = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             exclude: [\"torch/include\", \"**/tests\"]",
        )
        .expect("second declaration expands");
        assert_eq!(a, b, "canonical exclusions expand identically");
        // Anchored `pip` (top level only) and `**/pip` (any
        // depth) are different patterns and must not
        // collapse onto one slot.
        let top = parse_expand("name: P, version: \"1\", build: \"2\", exclude: [\"pip\"]")
            .expect("top-level pip declaration expands");
        let deep = parse_expand("name: P, version: \"1\", build: \"2\", exclude: [\"**/pip\"]")
            .expect("any-depth pip declaration expands");
        assert_ne!(top, deep, "pip and **/pip must differ");
        assert!(top.contains("\"PYTHON_EXCLUDE=pip\""), "{top}");
        assert!(deep.contains("\"PYTHON_EXCLUDE=**/pip\""), "{deep}");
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
                "name: P, version: \"1\", build: \"2\", exclude: [\"a/\"]",
                "trailing slash names an empty segment",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a,b\"]",
                "commas would split the joined build arg",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a b\"]",
                "whitespace is rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a;b\"]",
                "shell metacharacters are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"\"]",
                "empty entries name nothing",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"./pip\"]",
                "dot segments are rejected: write `pip` for the top level",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"./\"]",
                "a bare dot segment names nothing",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a/./b\"]",
                "dot segments inside a path are rejected",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a**b\"]",
                "`**` inside a segment is not a whole-segment globstar",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"**x\"]",
                "a segment starting with `**` is not a whole-segment globstar",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a/[b\"]",
                "unbalanced character class",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a/[]\"]",
                "empty character class",
            ),
            (
                "name: P, version: \"1\", build: \"2\", exclude: [\"a\\\\b\"]",
                "backslashes are not portable separators",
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
        // Standard glob shapes are all accepted.
        for good in [
            "**",
            "*",
            "**/tests",
            "pip",
            "pip-*.dist-info",
            "torch/**",
            "a/**/b",
            "?.pyc",
            "[a-z]*.py",
            "[!a]*.py",
            "-bad",
            "six.py",
        ] {
            let declaration =
                format!("name: P, version: \"1\", build: \"2\", exclude: [\"{good}\"]");
            assert!(
                parse_expand(&declaration).is_ok(),
                "glob pattern {good:?} must be accepted: {declaration}"
            );
        }
    }

    #[test]
    fn test_variant_emits_cfg_gated_twin_slots() {
        let expanded = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             packages: [\"mteb==2.28.22\"], \
             exclude: [\"**/tests\", \"**/test\", \"**/__pycache__\", \"torch/include\", \"pip\", \"pip-*.dist-info\"], \
             test_packages: [\"pytest==9.2.0\"], \
             test_exclude: [\"**/__pycache__\", \"torch/include\", \"pip\", \"pip-*.dist-info\"]",
        )
        .expect("valid test-variant declaration expands");
        // Two blocks, gated apart: release outside
        // test/debug builds, test variant inside them.
        assert_eq!(
            expanded.matches("container-artifacts").count(),
            2,
            "twin blocks expected: {expanded}"
        );
        assert!(
            expanded.contains("not (any (test"),
            "release block must be cfg-not gated: {expanded}"
        );
        assert_eq!(
            expanded.matches("debug_assertions").count(),
            2,
            "both gates must name debug_assertions: {expanded}"
        );
        let release_joined = "**/__pycache__,**/test,**/tests,pip,pip-*.dist-info,torch/include";
        let test_joined = "**/__pycache__,pip,pip-*.dist-info,torch/include";
        let release_digest = slot_digest(&[
            "mteb==2.28.22".to_string(),
            format!("exclude:{release_joined}"),
        ]);
        assert!(
            expanded.contains(&format!("python-p-1-2-{release_digest}/")),
            "release slot must keep the pre-variant digest: {expanded}"
        );
        let test_digest = slot_digest(&[
            "mteb==2.28.22".to_string(),
            "pytest==9.2.0".to_string(),
            format!("exclude:{test_joined}"),
            TEST_VARIANT_MARKER.to_string(),
        ]);
        assert!(
            expanded.contains(&format!("python-p-1-2-{test_digest}/")),
            "test slot carries packages, exclusions, and marker: {expanded}"
        );
        assert_ne!(release_digest, test_digest, "variants stage apart");
        // Test-only packages and exclusions appear once:
        // in the test block only.
        assert_eq!(
            expanded
                .matches("PYTHON_PACKAGES=mteb==2.28.22,pytest==9.2.0")
                .count(),
            1,
            "extended packages ride the test block only: {expanded}"
        );
        assert_eq!(
            expanded.matches("pytest").count(),
            1,
            "pytest must not leak into the release block: {expanded}"
        );
        assert_eq!(
            expanded
                .matches(&format!("PYTHON_EXCLUDE={release_joined}"))
                .count(),
            1,
            "release exclusions ride the release block only: {expanded}"
        );
        assert_eq!(
            expanded
                .matches(&format!("PYTHON_EXCLUDE={test_joined}"))
                .count(),
            1,
            "test exclusions ride the test block only: {expanded}"
        );
    }

    #[test]
    fn test_variant_inherits_release_exclude_without_test_exclude() {
        let expanded = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             packages: [\"flask==3.1.0\"], test_packages: [\"pytest==9.2.0\"]",
        )
        .expect("test-packages-only declaration expands");
        assert_eq!(
            expanded.matches("container-artifacts").count(),
            2,
            "{expanded}"
        );
        assert_eq!(
            expanded
                .matches("PYTHON_EXCLUDE=**/__pycache__,**/test,**/tests")
                .count(),
            2,
            "omitted test_exclude inherits the release list: {expanded}"
        );
        let test_digest = slot_digest(&[
            "flask==3.1.0".to_string(),
            "pytest==9.2.0".to_string(),
            "exclude:**/__pycache__,**/test,**/tests".to_string(),
            TEST_VARIANT_MARKER.to_string(),
        ]);
        assert!(
            expanded.contains(&format!("python-p-1-2-{test_digest}/")),
            "test slot: {expanded}"
        );
    }

    #[test]
    fn test_variant_without_test_packages_reuses_release_packages() {
        let expanded = parse_expand(
            "name: P, version: \"1\", build: \"2\", \
             packages: [\"flask==3.1.0\"], exclude: [\"pip\"], test_exclude: []",
        )
        .expect("test-exclude-only declaration expands");
        assert_eq!(
            expanded.matches("container-artifacts").count(),
            2,
            "{expanded}"
        );
        assert_eq!(
            expanded.matches("PYTHON_PACKAGES=flask==3.1.0").count(),
            2,
            "both variants carry the release packages: {expanded}"
        );
        assert_eq!(
            expanded.matches("PYTHON_EXCLUDE=").count(),
            1,
            "only the release block prunes: {expanded}"
        );
        let test_digest =
            slot_digest(&["flask==3.1.0".to_string(), TEST_VARIANT_MARKER.to_string()]);
        assert!(
            expanded.contains(&format!("python-p-1-2-{test_digest}/")),
            "test slot: {expanded}"
        );
    }

    #[test]
    fn without_test_variant_fields_expansion_stays_single_and_ungated() {
        let expanded =
            parse_expand("name: P, version: \"1\", build: \"2\", packages: [\"flask==3.1.0\"]")
                .expect("plain declaration expands");
        assert_eq!(
            expanded.matches("container-artifacts").count(),
            1,
            "single block without variant fields: {expanded}"
        );
        assert!(
            !expanded.contains("debug_assertions"),
            "no cfg gate without a variant: {expanded}"
        );
    }

    #[test]
    fn rejects_bad_test_variant_entries_and_duplicates() {
        for bad in [
            (
                "name: P, version: \"1\", build: \"2\", test_exclude: [\"../evil\"]",
                "test_exclude entries follow the exclude rules",
            ),
            (
                "name: P, version: \"1\", build: \"2\", test_packages: [\"-pytest\"]",
                "test_packages entries follow the package rules",
            ),
            (
                "name: P, version: \"1\", build: \"2\", test_packages: [\"pytest==9.2.0,pluggy\"]",
                "commas would split the joined build arg",
            ),
            (
                "name: P, version: \"1\", build: \"2\", test_exclude: [\"a\"], test_exclude: [\"b\"]",
                "duplicate test_exclude field",
            ),
            (
                "name: P, version: \"1\", build: \"2\", test_packages: [\"pytest\"], test_packages: [\"pluggy\"]",
                "duplicate test_packages field",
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
                "exclude:**/__pycache__,**/test,**/tests".to_string()
            ])
        );
        let worker_slot = format!(
            "container-artifacts/python-py313worker-3.13.18-20261215-{}/{{{{ env:OXDOCK_PYTHON_TRIPLE }}}}",
            slot_digest(&[
                "requests==2.32.3".to_string(),
                "exclude:**/__pycache__,**/test,**/tests".to_string()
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
                "exclude:**/__pycache__,**/test,**/tests".to_string()
            ])
        );
        let requests_slot = format!(
            "python-py313-3.13.18-20261215-{}",
            slot_digest(&[
                "requests==2.32.3".to_string(),
                "exclude:**/__pycache__,**/test,**/tests".to_string()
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

    /// Executes the prune section of the canonical
    /// `setup.oxfile` against synthetic trees. The section
    /// is extracted verbatim between its markers (with a
    /// test header binding `$sp` to the tree root), so the
    /// test cannot drift from what the container runs:
    /// reshaping it in setup.oxfile breaks the extraction
    /// loudly instead of testing a stale copy. OxDock is
    /// installed once through its own installer (piped
    /// stdin, checksum-verified) into a temp HOME. Needs
    /// network on first run.
    ///
    /// Note the two environment traps the harness sets
    /// explicitly: OxDock anchors stdin-script workspaces
    /// at `$CARGO_MANIFEST_DIR` when set (cargo test sets
    /// it) and at `$PWD` otherwise, so the runner removes
    /// the former and sets the latter to the tree. A glob
    /// crossing a symlink to outside the workspace aborts
    /// via OxDock's guard; a symlinked ancestor of the
    /// tree itself is canonicalized into the workspace
    /// root, so pruning proceeds on the real tree.
    #[cfg(unix)]
    #[test]
    #[ignore = "requires network to install OxDock"]
    fn dockerfile_prune_block_executes_against_a_tree() {
        use std::fs;
        use std::path::{Path, PathBuf};
        use std::process::Command;

        let setup_oxfile = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../python-interpreter-service/embedded-app/setup.oxfile"),
        )
        .expect("canonical setup.oxfile readable");
        let start_marker = "# --- prune-block:start ---";
        let end_marker = "# --- prune-block:end ---";
        let start = setup_oxfile
            .find(start_marker)
            .expect("prune block start marker in setup.oxfile");
        let end = setup_oxfile
            .find(end_marker)
            .expect("prune block end marker in setup.oxfile")
            + end_marker.len();
        let prune_section = &setup_oxfile[start..end];

        let dockerfile = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../python-interpreter-service/embedded-app/Dockerfile"),
        )
        .expect("canonical Dockerfile readable");
        let oxdock_version = dockerfile
            .lines()
            .find_map(|line| line.trim().strip_prefix("ARG OXDOCK_VERSION="))
            .map(str::trim)
            .expect("OXDOCK_VERSION pin in Dockerfile");

        fn write_file(path: &Path) {
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdirs");
            fs::write(path, b"x").expect("write file");
        }
        fn site_packages(root: &Path) -> PathBuf {
            root.join("python/lib/python3.13/site-packages")
        }
        fn fresh_root(label: &str) -> PathBuf {
            // Canonicalized so no component of the path is
            // itself a symlink (macOS temp dirs sit behind
            // the /var symlink).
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

        let oxhome = fs::canonicalize(std::env::temp_dir())
            .expect("temp dir")
            .join(format!(
                "embed-python-prune-test-{}-oxhome",
                std::process::id()
            ));
        let _ = fs::remove_dir_all(&oxhome);
        fs::create_dir_all(&oxhome).expect("oxhome dir");

        // Install OxDock once through its installer, piped
        // on stdin exactly as the Dockerfile bootstrap does.
        let install = Command::new("bash")
            .arg("-c")
            .arg(format!(
                "curl -fsSL https://github.com/jzombie/rust-oxdock/releases/download/v{oxdock_version}/install.sh | bash"
            ))
            .env("HOME", &oxhome)
            .status()
            .expect("run oxdock installer");
        assert!(install.success(), "oxdock installer succeeds");
        let oxbin = oxhome.join(".local/bin/oxdock");
        assert!(oxbin.is_file(), "oxdock installed at {oxbin:?}");

        // The extracted section, framed by a test header that
        // binds $sp to the tree the harness runs it in.
        let script_path = oxhome.join("prune-test.oxfile");
        fs::write(
            &script_path,
            format!(
                "IMPORT [STD]\nINHERIT_ENV [PYTHON_EXCLUDE]\nWORKSPACE LOCAL\nLET $sp: STRING = \".\"\n{prune_section}\nPRUNE_EXCLUSIONS($sp)\n"
            ),
        )
        .expect("write prune test script");

        fn run_prune(
            oxbin: &Path,
            script_path: &Path,
            site_packages: &Path,
            patterns: &str,
        ) -> std::process::ExitStatus {
            Command::new(oxbin)
                .arg("-")
                .current_dir(site_packages)
                .env("PYTHON_EXCLUDE", patterns)
                .env("PWD", site_packages)
                .env_remove("CARGO_MANIFEST_DIR")
                .stdin(fs::File::open(script_path).expect("open prune script"))
                .status()
                .expect("oxdock runs the prune section")
        }

        // Any-depth globs: `**/tests` and `**/__pycache__`
        // match files and directories at every depth.
        let root = fresh_root("globs");
        let sp = site_packages(&root);
        write_file(&sp.join("tests/top.py"));
        write_file(&sp.join("pkg/tests/nested.py"));
        write_file(&sp.join("pkg/__pycache__/x.pyc"));
        write_file(&sp.join("other/tests"));
        write_file(&sp.join("__pycache__"));
        write_file(&sp.join("keep.py"));
        let status = run_prune(&oxbin, &script_path, &sp, "**/tests,**/__pycache__");
        assert!(status.success(), "glob prune succeeds");
        assert!(!sp.join("tests").exists(), "top-level tests pruned");
        assert!(!sp.join("pkg/tests").exists(), "nested tests pruned");
        assert!(
            !sp.join("pkg/__pycache__").exists(),
            "nested __pycache__ pruned"
        );
        assert!(
            !sp.join("other/tests").exists(),
            "a file named tests matches the glob too"
        );
        assert!(
            !sp.join("__pycache__").exists(),
            "a file named __pycache__ matches the glob too"
        );
        assert!(sp.join("keep.py").is_file(), "unmatched file preserved");
        let _ = fs::remove_dir_all(&root);

        // Anchored patterns: top-level file and directory
        // only (nested namesake survives), a versioned
        // dist-info glob, and a nested exact path.
        let root = fresh_root("anchored");
        let sp = site_packages(&root);
        write_file(&sp.join("six.py"));
        write_file(&sp.join("pip/__init__.py"));
        write_file(&sp.join("foo/pip/x.py"));
        write_file(&sp.join("pip-1.0.dist-info/METADATA"));
        write_file(&sp.join("torch/include/h.h"));
        write_file(&sp.join("torch/lib.so"));
        let status = run_prune(
            &oxbin,
            &script_path,
            &sp,
            "six.py,pip,pip-*.dist-info,torch/include",
        );
        assert!(status.success(), "anchored prune succeeds");
        assert!(!sp.join("six.py").exists(), "top-level file removed");
        assert!(!sp.join("pip").exists(), "top-level pip directory removed");
        assert!(
            !sp.join("pip-1.0.dist-info").exists(),
            "versioned dist-info glob removed"
        );
        assert!(
            sp.join("foo/pip/x.py").is_file(),
            "nested pip directory preserved"
        );
        assert!(!sp.join("torch/include").exists(), "nested path removed");
        assert!(sp.join("torch/lib.so").is_file(), "sibling file preserved");
        let _ = fs::remove_dir_all(&root);

        // Overlapping matches within one glob (`pkg/**`
        // matches parents and children): the already-removed
        // children are skipped instead of failing the prune.
        let root = fresh_root("overlap");
        let sp = site_packages(&root);
        write_file(&sp.join("pkg/sub/test/x.txt"));
        write_file(&sp.join("pkg/mod.py"));
        write_file(&sp.join("top.py"));
        let status = run_prune(&oxbin, &script_path, &sp, "pkg/**");
        assert!(status.success(), "overlapping glob prune succeeds");
        assert!(!sp.join("pkg/sub").exists(), "matched subtree removed");
        assert!(sp.join("pkg/mod.py").is_file(), "unmatched sibling kept");
        assert!(sp.join("top.py").is_file(), "unrelated file kept");
        let _ = fs::remove_dir_all(&root);

        // A glob crossing an intermediate symlink to outside
        // the workspace aborts non-zero (OxDock's guard
        // refuses the escape) and leaves the target intact.
        let root = fresh_root("symlink-path");
        let sp = site_packages(&root);
        let outside = root.join("outside");
        write_file(&sp.join("keep.py"));
        write_file(&outside.join("evil/keep.txt"));
        std::os::unix::fs::symlink(&outside, sp.join("linkdir")).expect("symlink");
        let status = run_prune(&oxbin, &script_path, &sp, "linkdir/evil");
        assert!(!status.success(), "symlink-crossing glob must abort");
        assert!(
            outside.join("evil/keep.txt").is_file(),
            "symlink target intact"
        );
        let _ = fs::remove_dir_all(&root);

        // Nothing matches: prune is a no-op success (this is
        // also the stdlib-only shape in the full flow, where
        // the site-packages prefix simply matches nothing).
        let root = fresh_root("missing");
        let sp = site_packages(&root);
        write_file(&sp.join("keep.py"));
        let status = run_prune(&oxbin, &script_path, &sp, "**/tests,**/test,**/__pycache__");
        assert!(status.success(), "no-match prune succeeds");
        assert!(sp.join("keep.py").is_file(), "unmatched file preserved");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&oxhome);
    }
}
