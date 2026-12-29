#![doc = include_str!("../README.md")]
//! Proc-macro implementation behind `docker_embed!`.
//!
//! The macro parses a small, fixed-shape parameter set, validates it,
//! and generates a single `::docker_embed::oxdock_embed!` invocation
//! whose `script:` is a braced OxDock DSL program written directly
//! in `quote!` (`generate_tokens`): the DSL is written as DSL, with
//! user values interpolated as literals, path tokens, or argv
//! repetitions.
//!
//! The generated script is the pipeline:
//!
//! 1. probe for the `docker` CLI under `WORKSPACE SYSTEM` and fail the
//!    compile with an actionable message when it is missing;
//! 2. under `WORKSPACE LOCAL`, delete the previous export directory,
//!    but only when it carries the `.docker-embed-export` sentinel
//!    marker this macro writes after every successful build, so a
//!    misconfigured `dest` can never `rm -rf` a source directory;
//! 3. `docker build --output type=local,dest=.docker-embed/<dest>` against
//!    the real checkout (BuildKit exports the target stage's
//!    filesystem; the Dockerfile contract is a final pure `scratch`
//!    export stage, or `--target` naming one);
//! 4. write the sentinel marker into the export, then copy *only* the
//!    artifact tree into the OxDock snapshot under
//!    `<dest>/…` keys, strip the marker back out, and
//!    optionally assert the exported tree contains an expected file.

use docker_embed_shared::{
    DEFAULT_OUT_DIR, IMAGE_TAG_MARKER, MARKER_FILE, SCRATCH_DIR, scratch_dir_for_out_dir,
};
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token};
use syn::{bracketed, parenthesized};

// Location names (scratch dir, default staging dir, marker
// file, image-tag marker) are defined once in docker-embed-shared
// and shared with the facade crate, so macro, core, and clean
// cannot drift apart.

/// Largest context file registered for Cargo dep-info tracking. The
/// dummy `include_bytes!` reads the file at compile time, so huge
/// inputs stay fingerprint-only (still hashed whenever the expansion
/// runs for any other reason).
const MAX_TRACKED_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Build the `oxdock_embed!` script tokens.
///
/// - `manifest_dir`: consumer crate root used to derive
///   fingerprint anchors from its Dockerfile.
/// - `None` selects the legacy whole-context anchor; unit
///   tests pass it so the crate's own `embedded-app/` doctest
///   fixture cannot change the expected script.
fn generate_tokens(norm: &Normalized, manifest_dir: Option<&Path>) -> TokenStream2 {
    let span = Span::call_site();
    let lit = |value: &str| LitStr::new(value, span);

    let inherit_env: Vec<Ident> = norm
        .inherit_env
        .iter()
        .map(|name| Ident::new(name, span))
        .collect();
    let context_lit = lit(if norm.context.is_empty() {
        "."
    } else {
        &norm.context
    });
    let dest_lit = lit(&norm.dest);
    let dockerfile_lit = lit(&norm.dockerfile);
    let marker_lit = lit(MARKER_FILE);
    let tag_lit = lit(&norm.tag);
    let platform_lit = lit(norm.platform.as_deref().unwrap_or(""));
    let target_lit = lit(norm.target.as_deref().unwrap_or(""));
    let build_args: Vec<LitStr> = norm.build_args.iter().map(|v| lit(v)).collect();
    let docker_args: Vec<LitStr> = norm.docker_args.iter().map(|v| lit(v)).collect();
    let assert_entries: Vec<TokenStream2> = norm
        .assert_contains
        .iter()
        .map(|(file, needle)| {
            let (file_lit, needle_lit) = (lit(file), lit(needle));
            quote!(#file_lit : #needle_lit)
        })
        .collect();

    // Only the artifact tree enters the snapshot. Docker exports to
    // `.docker-embed/<dest>` at the crate root, outside the context,
    // so the context tree stays pure inputs and no build output ever
    // lands in it. The guarded-off anchor COPYs exist only for
    // OxDock's fingerprint walker, which tracks each literal COPY
    // source, so editing any Docker input re-runs this script.
    // Anchors are derived from the Dockerfile itself: every
    // context-relative COPY/ADD source, expanded to the files it
    // matches in the context tree, minus entries the project's
    // ignore files exclude, nested package directories (cargo
    // packaging drops them downstream), and the staging directory.
    // The Dockerfile and ignore files ship verbatim, and the
    // excluded paths are absent downstream, so the derived set
    // (and the script, hence the fingerprint) is identical in dev
    // and packaged trees. Plain literal sources track exact files;
    // templated sources would collapse tracking to their parent
    // directory. A Dockerfile with no parsable COPY sources falls
    // back to the legacy whole-context anchor. The real COPY
    // sources the export dir via `$DIST_DIR`, templated so the
    // walker does not also track previous build outputs (circular).
    // COPY args are quoted template literals: bare template groups
    // fuse with neighbours in the walker's span-less reconstruction
    // (`{{ $DEST_SEGMENT }}{{ $DEST_SEGMENT }}` reads as one arg).
    let anchor_src_lit = lit(&format!("{}/{}", norm.context, "{{ $DEST_SEGMENT }}"));
    let plain_src_lit = lit("{{ $DIST_DIR }}");
    let dest_template_lit = lit("{{ $DEST_SEGMENT }}");

    let anchor_steps: Vec<TokenStream2> = match manifest_dir.and_then(|manifest_dir| {
        let context_abs = manifest_dir.join(&norm.context);
        let dockerfile_abs = context_abs.join(&norm.dockerfile);
        let skip_abs = manifest_dir.join(&norm.out_dir);
        let ignores = IgnoreRules::load(manifest_dir, &context_abs);
        let files = fingerprint_files(&context_abs, &dockerfile_abs, &skip_abs, &ignores);
        if files.is_empty() { None } else { Some(files) }
    }) {
        Some(files) => files
            .iter()
            .map(|rel| {
                let src_path = if norm.context.is_empty() {
                    rel.clone()
                } else {
                    format!("{}/{}", norm.context, rel)
                };
                let src = lit(&src_path);
                quote!([bool:false] COPY --from-workspace LOCAL #src #dest_template_lit;)
            })
            .collect(),
        None => {
            vec![
                quote!([bool:false] COPY --from-workspace LOCAL #anchor_src_lit #dest_template_lit;),
            ]
        }
    };

    let fail_lit = lit(
        "docker not found on PATH: install Docker Desktop or Docker Engine (and start it), then rebuild",
    );
    let marker_file = MARKER_FILE;
    let refuse_lit = lit(&format!(
        "refusing to delete {{{{ $DIST_DIR }}}} before the docker build: it has no {marker_file} marker, so docker-embed did not produce it. Delete it manually if that is intended, then rebuild"
    ));
    let marker_write_lit = lit(
        "generated by docker-embed after a successful docker build; safe to delete (rebuild regenerates it)",
    );

    let inherit_step = if inherit_env.is_empty() {
        quote!()
    } else {
        quote!(INHERIT_ENV [#(#inherit_env),*];)
    };

    // Scratch exports mirror nested staging subdirs; the
    // mirroring rule lives in docker-embed-shared.
    let scratch_parent = lit(&scratch_dir_for_out_dir(&norm.out_dir));

    quote! {
        #inherit_step
        IMPORT [STD];

        CONST $CONTEXT_DIR : STRING = #context_lit;
        CONST $DEST_SEGMENT : STRING = #dest_lit;
        CONST $DIST_DIR : STRING = PATH_JOIN(#scratch_parent, $DEST_SEGMENT);
        CONST $DOCKERFILE_PATH : STRING = PATH_JOIN($CONTEXT_DIR, #dockerfile_lit);
        CONST $MARKER_FILE : STRING = #marker_lit;
        CONST $TAG : STRING = #tag_lit;
        CONST $PLATFORM : STRING = #platform_lit;
        CONST $TARGET : STRING = #target_lit;
        CONST $BUILD_ARGS : LIST<STRING> = [#(#build_args),*];
        CONST $DOCKER_ARGS : LIST<STRING> = [#(#docker_args),*];
        CONST $ASSERTS : MAP<ANY> = { #(#assert_entries),* };

        WORKSPACE SYSTEM;
        LET $has_docker : BOOL = IS_EXEC("docker");
        IF !$has_docker { FAIL #fail_lit; };

        WORKSPACE LOCAL;
        LET $has_dist : BOOL = IS_DIR($DIST_DIR);
        IF $has_dist {
            LET $has_marker : BOOL = IS_FILE(PATH_JOIN($DIST_DIR, $MARKER_FILE));
            IF !$has_marker { FAIL #refuse_lit; }
            REMOVE --recursive "{{ $DIST_DIR }}";
        };

        LET $argv : LIST<STRING> = ["docker", "build", "--output", "type=local,dest={{ $DIST_DIR }}", "-t", $TAG];
        IF $PLATFORM != "" {
            LIST_APPEND $argv "--platform";
            LIST_APPEND $argv "{{ $PLATFORM }}";
        };
        IF $TARGET != "" {
            LIST_APPEND $argv "--target";
            LIST_APPEND $argv "{{ $TARGET }}";
        };
        FOR $arg : STRING IN $BUILD_ARGS {
            LIST_APPEND $argv "--build-arg";
            LIST_APPEND $argv "{{ $arg }}";
        };
        FOR $arg : STRING IN $DOCKER_ARGS { LIST_APPEND $argv "{{ $arg }}"; };
        LIST_APPEND $argv "-f";
        LIST_APPEND $argv "{{ $DOCKERFILE_PATH }}";
        LIST_APPEND $argv "{{ $CONTEXT_DIR }}";
        RUN $argv;

        WRITE "{{ $DIST_DIR }}/{{ $MARKER_FILE }}" #marker_write_lit;

        WORKSPACE SNAPSHOT;
        #(#anchor_steps)*
        COPY --from-workspace LOCAL #plain_src_lit #dest_template_lit;
        REMOVE "{{ $DEST_SEGMENT }}/{{ $MARKER_FILE }}";
        FOR $file : STRING, $needle : STRING IN $ASSERTS {
            LET $body : STRING = READ "{{ $DEST_SEGMENT }}/{{ $file }}";
            ASSERT_CONTAINS $body "{{ $needle }}";
        };
    }
}

#[proc_macro]
pub fn docker_embed(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as MacroInput);
    expand(input).into()
}

fn expand(input: MacroInput) -> TokenStream2 {
    match expand_inner(&input) {
        Ok(ts) => ts,
        Err(err) => err.to_compile_error(),
    }
}

fn expand_inner(input: &MacroInput) -> syn::Result<TokenStream2> {
    let norm = Normalized::validate(input)?;
    let name = &input.name;
    let out_dir = LitStr::new(&norm.out_dir, input.out_dir_span());
    // Explicit LOCAL root at the consumer manifest (#465 R2). The
    // root field stays out of the script text, so the fingerprint
    // (hence vendored staging validation) is location-independent.
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let root_field = match &manifest_dir {
        Some(manifest_dir) => {
            let root_lit = LitStr::new(&manifest_dir.to_string_lossy(), Span::call_site());
            quote!(root: #root_lit,)
        }
        None => quote!(),
    };
    // Emit braced DSL, not a string literal.
    let script_inner = generate_tokens(&norm, manifest_dir.as_deref());
    let script: TokenStream2 = proc_macro2::TokenTree::Group(proc_macro2::Group::new(
        proc_macro2::Delimiter::Brace,
        script_inner,
    ))
    .into();
    let tracked = tracked_inputs_tokens(&norm, name);
    // Absolute path through the facade crate: consumers depend only on
    // `docker-embed`, which re-exports `oxdock_embed!`.
    Ok(quote! {
        ::docker_embed::oxdock_embed! {
            name: #name,
            out_dir: #out_dir,
            #root_field
            script: #script
        }
        impl ::docker_embed::EmbeddedAssets for #name {
            fn embedded_file(
                path: &str,
            ) -> Option<::docker_embed::EmbeddedAsset> {
                Self::get(path).map(|file| ::docker_embed::EmbeddedAsset {
                    data: file.data,
                    sha256: file.metadata.sha256_hash(),
                })
            }
        }
        #tracked
    })
}

/// Dependency-tracking references for Cargo freshness: a dead static
/// holding one `include_bytes!` per context file. Rustc records every
/// `include_bytes!` path in dep-info, so editing a context file
/// re-runs this crate's compilation (and thus this macro) with no
/// consumer build.rs. The OxDock fingerprint then decides whether
/// Docker itself re-runs. This emitted code is outside the DSL
/// script, so script fingerprints (and vendored staging hashes) are
/// unaffected.
fn tracked_inputs_tokens(norm: &Normalized, name: &Ident) -> TokenStream2 {
    match std::env::var_os("CARGO_MANIFEST_DIR") {
        Some(manifest_dir) => tracked_inputs_in(norm, name, &PathBuf::from(manifest_dir)),
        None => quote!(),
    }
}

fn tracked_inputs_in(norm: &Normalized, name: &Ident, manifest_dir: &Path) -> TokenStream2 {
    let context_dir = manifest_dir.join(&norm.context);
    let out_dir_abs = manifest_dir.join(&norm.out_dir);
    let ignores = IgnoreRules::load(manifest_dir, &context_dir);
    let mut files = Vec::new();
    collect_context_files(&context_dir, &out_dir_abs, &ignores, &mut files);
    files.sort();
    let span = Span::call_site();
    let refs: Vec<TokenStream2> = files
        .iter()
        .map(|path| {
            let lit = LitStr::new(&path.to_string_lossy(), span);
            quote!(include_bytes!(#lit))
        })
        .collect();
    let static_name = Ident::new(
        &format!(
            "__DOCKER_EMBED_TRACKED_INPUTS_{}",
            name.to_string().to_uppercase()
        ),
        span,
    );
    quote! {
        #[allow(dead_code)]
        static #static_name: &[&[u8]] = &[#(#refs),*];
    }
}

fn collect_context_files(
    dir: &Path,
    skip_abs: &Path,
    ignores: &IgnoreRules,
    out: &mut Vec<PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            if path == skip_abs || ignores.is_ignored(&path, true) {
                continue;
            }
            collect_context_files(&path, skip_abs, ignores, out);
        } else if metadata.is_file()
            && metadata.len() <= MAX_TRACKED_FILE_BYTES
            && !ignores.is_ignored(&path, false)
        {
            out.push(path);
        }
    }
}

/// True when `dir` holds a `Cargo.toml`: a nested package cargo
/// packaging excludes from the published crate.
fn is_nested_package_dir(dir: &Path) -> bool {
    dir.join("Cargo.toml").is_file()
}

/// Exclusions declared by the project itself, loaded from the
/// ignore files present at the manifest and context roots.
/// Files are discovered by listing those roots, not enumerated:
/// what counts as build output is whatever the project already
/// declares ignored.
struct IgnoreRules {
    files: Vec<(PathBuf, Vec<IgnorePattern>)>,
}

struct IgnorePattern {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
}

impl IgnoreRules {
    fn load(manifest_dir: &Path, context_dir: &Path) -> Self {
        let mut files = Vec::new();
        let mut bases: Vec<&Path> = Vec::new();
        for base in [manifest_dir, context_dir] {
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
        for base in bases {
            let Ok(entries) = std::fs::read_dir(base) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .collect();
            paths.sort();
            for path in paths {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if !name.ends_with("ignore") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let patterns = text.lines().filter_map(parse_ignore_line).collect();
                files.push((base.to_path_buf(), patterns));
            }
        }
        IgnoreRules { files }
    }

    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let mut ignored = false;
        for (base, patterns) in &self.files {
            let Ok(rel) = path.strip_prefix(base) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            let segs: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            for pattern in patterns {
                if pattern_matches(pattern, &segs, is_dir) {
                    ignored = !pattern.negated;
                }
            }
        }
        ignored
    }
}

fn parse_ignore_line(raw: &str) -> Option<IgnorePattern> {
    let mut line = raw.trim_end().to_string();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut negated = false;
    if let Some(rest) = line
        .strip_prefix("\\#")
        .or_else(|| line.strip_prefix("\\!"))
    {
        line = rest.to_string();
    } else if let Some(rest) = line.strip_prefix('!') {
        negated = true;
        line = rest.to_string();
    }
    let dir_only = line.ends_with('/');
    let body = line.trim_end_matches('/');
    let anchored = body.starts_with('/') || body.chars().skip(1).any(|c| c == '/');
    let segments: Vec<String> = body
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if segments.is_empty() {
        return None;
    }
    Some(IgnorePattern {
        negated,
        dir_only,
        anchored,
        segments,
    })
}

/// True when `pattern` matches `segs` itself or any parent
/// directory of it (excluding a directory excludes its contents).
fn pattern_matches(pattern: &IgnorePattern, segs: &[String], is_dir: bool) -> bool {
    for end in 1..=segs.len() {
        let matched_is_dir = end < segs.len() || is_dir;
        if pattern.dir_only && !matched_is_dir {
            continue;
        }
        let prefix = &segs[..end];
        let hit = if pattern.anchored {
            segments_match(&pattern.segments, prefix)
        } else {
            // Single-segment patterns match a name at any depth.
            segments_match(&pattern.segments, &prefix[prefix.len() - 1..])
        };
        if hit {
            return true;
        }
    }
    false
}

fn segments_match(pattern: &[String], segs: &[String]) -> bool {
    if pattern.is_empty() {
        return segs.is_empty();
    }
    if pattern[0] == "**" {
        return (0..=segs.len()).any(|skip| segments_match(&pattern[1..], &segs[skip..]));
    }
    if segs.is_empty() {
        return false;
    }
    segment_match(&pattern[0], &segs[0]) && segments_match(&pattern[1..], &segs[1..])
}

/// Glob match within one path segment: `*` and `?` only.
fn segment_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut retry) = (usize::MAX, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            retry = ti;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            retry += 1;
            ti = retry;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Files to anchor the fingerprint on, relative to the context:
/// every file the Dockerfile copies from the context, minus
/// entries the project's ignore files exclude, nested package
/// directories, and `skip_abs` (the staging directory). The
/// excluded paths are absent from a packaged tree, so the result
/// is the same set a downstream build derives.
fn fingerprint_files(
    context_abs: &Path,
    dockerfile_abs: &Path,
    skip_abs: &Path,
    ignores: &IgnoreRules,
) -> Vec<String> {
    let sources = dockerfile_copy_sources(dockerfile_abs);
    if sources.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    collect_candidate_files(context_abs, skip_abs, ignores, "", &mut candidates);
    candidates.retain(|rel| sources.iter().any(|source| source_matches(source, rel)));
    candidates.sort();
    candidates.dedup();
    candidates
}

fn collect_candidate_files(
    dir: &Path,
    skip_abs: &Path,
    ignores: &IgnoreRules,
    rel: &str,
    out: &mut Vec<String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let path = entry.path();
        if path == skip_abs {
            continue;
        }
        let rel_path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if path.is_dir() {
            if ignores.is_ignored(&path, true) || is_nested_package_dir(&path) {
                continue;
            }
            collect_candidate_files(&path, skip_abs, ignores, &rel_path, out);
        } else if path.is_file() && !ignores.is_ignored(&path, false) {
            out.push(rel_path);
        }
    }
}

/// Context-relative sources of every COPY/ADD in the Dockerfile
/// that reads from the build context (no `--from`). Shell and
/// JSON-array forms, flags, and line continuations are handled.
fn dockerfile_copy_sources(dockerfile: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dockerfile) else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    let mut logical = String::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some(stripped) = line.strip_suffix('\\') {
            logical.push_str(stripped);
            logical.push(' ');
            continue;
        }
        logical.push_str(line);
        let instruction = logical.trim().to_string();
        logical.clear();
        if instruction.is_empty() || instruction.starts_with('#') {
            continue;
        }
        let mut words = instruction.splitn(2, |c: char| c.is_whitespace());
        let Some(keyword) = words.next() else {
            continue;
        };
        if !keyword.eq_ignore_ascii_case("COPY") && !keyword.eq_ignore_ascii_case("ADD") {
            continue;
        }
        let Some(rest) = words.next() else {
            continue;
        };
        if let Some(mut parsed) = parse_copy_sources(rest) {
            sources.append(&mut parsed);
        }
    }
    sources
}

fn parse_copy_sources(rest: &str) -> Option<Vec<String>> {
    let mut rest = rest.trim();
    while let Some(stripped) = rest.strip_prefix("--") {
        let flag_len = stripped
            .find(|c: char| c.is_whitespace())
            .map(|idx| idx + 2)
            .unwrap_or(rest.len());
        let flag = &rest[..flag_len];
        if flag.starts_with("--from=") || flag == "--from" {
            return None;
        }
        rest = rest[flag_len..].trim_start();
        if rest.is_empty() {
            return None;
        }
    }
    let tokens = if rest.starts_with('[') {
        parse_json_string_array(rest)?
    } else {
        tokenize_shell(rest)?
    };
    if tokens.len() < 2 {
        return None;
    }
    let sources: Vec<String> = tokens[..tokens.len() - 1]
        .iter()
        .filter(|token| !token.starts_with("<<"))
        .map(|token| token.trim_end_matches('/').to_string())
        .filter(|token| !token.is_empty())
        .collect();
    if sources.is_empty() {
        None
    } else {
        Some(sources)
    }
}

fn tokenize_shell(text: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    // `in_token` tracks token presence separately from content,
    // so a quoted empty string yields an empty token instead
    // of vanishing, and an unterminated quote fails closed
    // (the caller then falls back to the whole-context anchor).
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                } else {
                    current.push(c);
                }
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                    in_token = true;
                } else if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                        in_token = true;
                    }
                } else if c.is_whitespace() {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else {
                    current.push(c);
                    in_token = true;
                }
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if in_token {
        tokens.push(current);
    }
    Some(tokens)
}

fn parse_json_string_array(text: &str) -> Option<Vec<String>> {
    serde_json::from_str(text).ok()
}

/// True when the context-relative `source` (a COPY operand, glob
/// allowed) covers the file at `rel`.
fn source_matches(source: &str, rel: &str) -> bool {
    let source = source.trim_end_matches('/');
    if source.is_empty() || source == "." {
        return true;
    }
    if source.starts_with('/') || source.split('/').any(|segment| segment == "..") {
        return false;
    }
    if source.contains(['*', '?', '[']) {
        let pattern: Vec<String> = source.split('/').map(str::to_string).collect();
        let rel_segs: Vec<String> = rel.split('/').map(str::to_string).collect();
        return (1..=rel_segs.len()).any(|end| segments_match(&pattern, &rel_segs[..end]));
    }
    rel == source || rel.starts_with(&format!("{source}/"))
}

/// Parsed `docker_embed!` invocation. Fields may appear in any order,
/// each at most once; unknown or duplicate fields are hard errors.
struct MacroInput {
    /// Generated asset struct name. Defaults to `Assets`.
    name: Ident,
    name_seen: bool,
    /// Manifest-relative Docker build context directory. Required.
    context: Option<LitStr>,
    /// OxDock staging directory (manifest-relative). Default `DEFAULT_OUT_DIR`.
    out_dir: Option<LitStr>,
    /// Dockerfile path relative to `context`. Default `Dockerfile`.
    dockerfile: Option<LitStr>,
    /// Single-segment export directory name under `context`.
    /// Default `dist`.
    dest: Option<LitStr>,
    /// Docker image tag for the build. Default
    /// `{{ env:CARGO_PKG_NAME }}-docker-embed-<lowercased name>`.
    tag: Option<LitStr>,
    /// Build stage to export (`docker build --target`). Default: the
    /// Dockerfile's final stage.
    target: Option<LitStr>,
    /// `--platform` value forwarded to `docker build`.
    platform: Option<LitStr>,
    /// `--build-arg` values, in order. DSL templates such as
    /// `{{ env:FOO }}` are expanded by OxDock.
    build_args: Vec<LitStr>,
    build_args_seen: bool,
    /// Extra verbatim `docker build` argv elements (escape hatch for
    /// e.g. `--secret`, `--network=none`, `--pull`).
    docker_args: Vec<LitStr>,
    docker_args_seen: bool,
    /// Additional host environment variables for OxDock to inherit
    /// (`INHERIT_ENV`), for use by `{{ env:NAME }}` templates.
    /// `CARGO_PKG_NAME` is always inherited; repeating it is harmless.
    inherit_env: Vec<(String, Span)>,
    inherit_env_seen: bool,
    /// Optional assertion pairs `(file, needle)`, written either as
    /// one pair `("index.html", "...")` or a list of pairs
    /// `[("a.txt", "..."), ("b.txt", "...")]`: fail the compile
    /// unless each exported `<dest>/<file>` contains its `needle`.
    assert_contains: Vec<(LitStr, LitStr)>,
    assert_contains_seen: bool,
}

impl MacroInput {
    fn out_dir_span(&self) -> Span {
        self.out_dir
            .as_ref()
            .map(|lit| lit.span())
            .unwrap_or_else(Span::call_site)
    }
}

fn err<T>(span: Span, msg: impl Into<String>) -> syn::Result<T> {
    Err(syn::Error::new(span, msg.into()))
}

impl Parse for MacroInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut parsed = MacroInput {
            name: Ident::new("Assets", Span::call_site()),
            name_seen: false,
            context: None,
            out_dir: None,
            dockerfile: None,
            dest: None,
            tag: None,
            target: None,
            platform: None,
            build_args: Vec::new(),
            build_args_seen: false,
            docker_args: Vec::new(),
            docker_args_seen: false,
            inherit_env: Vec::new(),
            inherit_env_seen: false,
            assert_contains: Vec::new(),
            assert_contains_seen: false,
        };

        while !input.is_empty() {
            let label: Ident = input.parse()?;
            let label_span = label.span();
            input.parse::<Token![:]>()?;
            match label.to_string().as_str() {
                "name" => {
                    if parsed.name_seen {
                        return err(label_span, "duplicate `name` field in docker_embed!");
                    }
                    parsed.name_seen = true;
                    parsed.name = input.parse()?;
                }
                "context" => {
                    if parsed.context.is_some() {
                        return err(label_span, "duplicate `context` field in docker_embed!");
                    }
                    parsed.context = Some(input.parse()?);
                }
                "out_dir" => {
                    if parsed.out_dir.is_some() {
                        return err(label_span, "duplicate `out_dir` field in docker_embed!");
                    }
                    parsed.out_dir = Some(input.parse()?);
                }
                "dockerfile" => {
                    if parsed.dockerfile.is_some() {
                        return err(label_span, "duplicate `dockerfile` field in docker_embed!");
                    }
                    parsed.dockerfile = Some(input.parse()?);
                }
                "dest" => {
                    if parsed.dest.is_some() {
                        return err(label_span, "duplicate `dest` field in docker_embed!");
                    }
                    parsed.dest = Some(input.parse()?);
                }
                "tag" => {
                    if parsed.tag.is_some() {
                        return err(label_span, "duplicate `tag` field in docker_embed!");
                    }
                    parsed.tag = Some(input.parse()?);
                }
                "target" => {
                    if parsed.target.is_some() {
                        return err(label_span, "duplicate `target` field in docker_embed!");
                    }
                    parsed.target = Some(input.parse()?);
                }
                "platform" => {
                    if parsed.platform.is_some() {
                        return err(label_span, "duplicate `platform` field in docker_embed!");
                    }
                    parsed.platform = Some(input.parse()?);
                }
                "build_args" => {
                    if parsed.build_args_seen {
                        return err(label_span, "duplicate `build_args` field in docker_embed!");
                    }
                    parsed.build_args_seen = true;
                    parsed.build_args = parse_litstr_list(input)?;
                }
                "docker_args" => {
                    if parsed.docker_args_seen {
                        return err(label_span, "duplicate `docker_args` field in docker_embed!");
                    }
                    parsed.docker_args_seen = true;
                    parsed.docker_args = parse_litstr_list(input)?;
                }
                "inherit_env" => {
                    if parsed.inherit_env_seen {
                        return err(label_span, "duplicate `inherit_env` field in docker_embed!");
                    }
                    parsed.inherit_env_seen = true;
                    parsed.inherit_env = parse_env_list(input)?;
                }
                "assert_contains" => {
                    if parsed.assert_contains_seen {
                        return err(
                            label_span,
                            "duplicate `assert_contains` field in docker_embed!",
                        );
                    }
                    parsed.assert_contains_seen = true;
                    if input.peek(syn::token::Bracket) {
                        let content;
                        bracketed!(content in input);
                        while !content.is_empty() {
                            parsed.assert_contains.push(parse_assert_pair(&content)?);
                            if !content.is_empty() {
                                content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        parsed.assert_contains.push(parse_assert_pair(input)?);
                    }
                }
                other => {
                    return err(
                        label_span,
                        format!(
                            "unknown docker_embed! field `{other}`: expected one of \
                             name, context, out_dir, dockerfile, dest, tag, target, \
                             platform, build_args, docker_args, inherit_env, assert_contains"
                        ),
                    );
                }
            }
            let _ = input.parse::<Token![,]>().ok();
        }

        if parsed.context.is_none() {
            return err(
                input.span(),
                "docker_embed! requires a `context: \"<dir>\"` field \
                 (the manifest-relative Docker build context)",
            );
        }
        Ok(parsed)
    }
}

fn parse_assert_pair(input: ParseStream) -> syn::Result<(LitStr, LitStr)> {
    let content;
    parenthesized!(content in input);
    let file: LitStr = content.parse()?;
    content.parse::<Token![,]>()?;
    let needle: LitStr = content.parse()?;
    if !content.is_empty() {
        return err(
            content.span(),
            "assert_contains entries expect exactly (file, needle)",
        );
    }
    Ok((file, needle))
}

fn parse_litstr_list(input: ParseStream) -> syn::Result<Vec<LitStr>> {
    let content;
    bracketed!(content in input);
    let mut values = Vec::new();
    while !content.is_empty() {
        values.push(content.parse::<LitStr>()?);
        if !content.is_empty() {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(values)
}

fn parse_env_list(input: ParseStream) -> syn::Result<Vec<(String, Span)>> {
    let content;
    bracketed!(content in input);
    let mut values = Vec::new();
    while !content.is_empty() {
        if content.peek(LitStr) {
            let lit: LitStr = content.parse()?;
            values.push((lit.value(), lit.span()));
        } else {
            let ident: Ident = content.parse()?;
            let span = ident.span();
            values.push((ident.to_string(), span));
        }
        if !content.is_empty() {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(values)
}

/// Validated, normalized parameter values ready for script generation.
struct Normalized {
    context: String,
    out_dir: String,
    dockerfile: String,
    dest: String,
    /// Raw DSL string content for the `-t` argument (templates kept).
    tag: String,
    target: Option<String>,
    platform: Option<String>,
    build_args: Vec<String>,
    docker_args: Vec<String>,
    /// Deduplicated, in listed order. `CARGO_PKG_NAME` is included
    /// only when the tag templates it (expansion-time fallback).
    inherit_env: Vec<String>,
    assert_contains: Vec<(String, String)>,
}

impl Normalized {
    fn validate(input: &MacroInput) -> syn::Result<Self> {
        let context_lit = input.context.as_ref().expect("parser requires context");
        // `.` names the crate root itself: the empty normalized
        // path joins back to the manifest directory everywhere.
        let context = if context_lit.value().trim_end_matches('/') == "." {
            String::new()
        } else {
            normalize_rel_path(&context_lit.value(), context_lit.span(), "context")?
        };

        let (out_dir, _out_span) = match &input.out_dir {
            Some(lit) => {
                let resolved = resolve_env_templates(&lit.value(), lit.span(), "out_dir")?;
                (
                    normalize_rel_path(&resolved, lit.span(), "out_dir")?,
                    lit.span(),
                )
            }
            None => (DEFAULT_OUT_DIR.to_string(), context_lit.span()),
        };

        let dockerfile = match &input.dockerfile {
            Some(lit) => normalize_rel_path(&lit.value(), lit.span(), "dockerfile")?,
            None => "Dockerfile".to_string(),
        };

        let dest = match &input.dest {
            Some(lit) => {
                let dest = normalize_rel_path(&lit.value(), lit.span(), "dest")?;
                if dest.contains('/') {
                    let scratch_dir = SCRATCH_DIR;
                    return err(
                        lit.span(),
                        format!(
                            "docker_embed! `dest` must be a single path segment \
                             (got `{dest}`); the export directory lives at \
                             `{scratch_dir}/<dest>`"
                        ),
                    );
                }
                dest
            }
            None => "dist".to_string(),
        };

        let tag = match &input.tag {
            Some(lit) => {
                let tag = lit.value();
                check_no_whitespace(&tag, lit.span(), "tag")?;
                tag
            }
            None => {
                // Bake the package name as a literal when available: an
                // `{{ env:... }}` template would fold a host env value
                // into OxDock's script fingerprint, breaking vendored
                // staging validation across build contexts.
                let pkg = std::env::var("CARGO_PKG_NAME")
                    .unwrap_or_else(|_| "{{ env:CARGO_PKG_NAME }}".to_string());
                let tag_marker = IMAGE_TAG_MARKER;
                format!("{pkg}{tag_marker}{}", input.name.to_string().to_lowercase())
            }
        };

        let target = match &input.target {
            Some(lit) => {
                check_no_whitespace(&lit.value(), lit.span(), "target")?;
                Some(lit.value())
            }
            None => None,
        };

        let platform = match &input.platform {
            Some(lit) => {
                check_no_whitespace(&lit.value(), lit.span(), "platform")?;
                Some(lit.value())
            }
            None => None,
        };

        let mut build_args = Vec::new();
        for lit in &input.build_args {
            let value = lit.value();
            if value.is_empty() {
                return err(
                    lit.span(),
                    "docker_embed! build_args entries must not be empty",
                );
            }
            build_args.push(value);
        }

        let mut docker_args = Vec::new();
        for lit in &input.docker_args {
            let value = lit.value();
            if value.is_empty() {
                return err(
                    lit.span(),
                    "docker_embed! docker_args entries must not be empty",
                );
            }
            docker_args.push(value);
        }

        // CARGO_PKG_NAME is inherited by default only when the tag
        // templates it; a literal tag keeps the fingerprint free of
        // host env values (see the default tag above).
        let mut inherit_env = if tag.contains("{{ env:CARGO_PKG_NAME }}") {
            vec!["CARGO_PKG_NAME".to_string()]
        } else {
            Vec::new()
        };
        for (name, span) in &input.inherit_env {
            if name.is_empty()
                || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                || name.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                return err(
                    *span,
                    format!(
                        "docker_embed! inherit_env entry `{name}` is not a valid environment variable name"
                    ),
                );
            }
            if !inherit_env.contains(name) {
                inherit_env.push(name.clone());
            }
        }

        let mut assert_contains = Vec::new();
        for (file, needle) in &input.assert_contains {
            let file = normalize_rel_path(&file.value(), file.span(), "assert_contains file")?;
            assert_contains.push((file, needle.value()));
        }

        Ok(Normalized {
            context,
            out_dir,
            dockerfile,
            dest,
            tag,
            target,
            platform,
            build_args,
            docker_args,
            inherit_env,
            assert_contains,
        })
    }
}

/// Resolve `{{ env:NAME }}` placeholders from the expansion
/// environment (values a build script publishes via
/// `cargo:rustc-env` reach the proc macro this way). Used for
/// `out_dir` so platform-specific payloads stage under a
/// per-target subdir instead of one shared slot. The resolved
/// value still passes full path validation afterwards.
fn resolve_env_templates(value: &str, span: Span, field: &str) -> syn::Result<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("{{ env:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "{{ env:".len()..];
        let Some(end) = after.find("}}") else {
            return err(
                span,
                format!(
                    "docker_embed! `{field}` contains an unterminated env template (got `{value}`)"
                ),
            );
        };
        let name = after[..end].trim();
        if name.is_empty()
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || name.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return err(
                span,
                format!(
                    "docker_embed! `{field}` contains an invalid env template name `{name}` (got `{value}`)"
                ),
            );
        }
        let resolved = match std::env::var(name) {
            Ok(value) => value,
            Err(_) => {
                return err(
                    span,
                    format!(
                        "docker_embed! `{field}` env template `{name}` is not set in the expansion environment (got `{value}`)"
                    ),
                );
            }
        };
        out.push_str(&resolved);
        rest = &after[end + "}}".len()..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Normalize a manifest-relative forward-slash path: trim trailing
/// slashes, drop `.` segments, and reject empty, absolute,
/// drive-prefixed, backslashed, or parent-escaping values.
fn normalize_rel_path(value: &str, span: Span, field: &str) -> syn::Result<String> {
    let trimmed = value.trim_end_matches('/');
    if trimmed.is_empty() {
        return err(span, format!("docker_embed! `{field}` must not be empty"));
    }
    if trimmed.contains('\\') {
        return err(
            span,
            format!(
                "docker_embed! `{field}` must use forward slashes, not backslashes (got `{value}`)"
            ),
        );
    }
    if trimmed.starts_with('/') {
        return err(
            span,
            format!(
                "docker_embed! `{field}` must be relative to the crate manifest (got `{value}`)"
            ),
        );
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return err(
            span,
            format!(
                "docker_embed! `{field}` must be a relative path, not a drive path (got `{value}`)"
            ),
        );
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" => {
                return err(
                    span,
                    format!(
                        "docker_embed! `{field}` contains an empty path segment (got `{value}`)"
                    ),
                );
            }
            "." => {}
            ".." => {
                return err(
                    span,
                    format!(
                        "docker_embed! `{field}` must not contain `..` segments (got `{value}`)"
                    ),
                );
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return err(
            span,
            format!("docker_embed! `{field}` must name a path below the manifest (got `{value}`)"),
        );
    }
    Ok(segments.join("/"))
}

/// Reject literal whitespace outside `{{ ... }}` templates: a tag,
/// target, or platform containing a real space can never be a valid
/// single `docker build` argument, while template syntax legitimately
/// contains spaces that expand away.
fn check_no_whitespace(value: &str, span: Span, field: &str) -> syn::Result<()> {
    if value.is_empty() {
        return err(span, format!("docker_embed! `{field}` must not be empty"));
    }
    let mut rest = value;
    let mut literal = String::new();
    while let Some(start) = rest.find("{{") {
        literal.push_str(&rest[..start]);
        match rest[start..].find("}}") {
            Some(end) => rest = &rest[start + end + 2..],
            None => {
                literal.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    literal.push_str(rest);
    if literal.chars().any(char::is_whitespace) {
        return err(
            span,
            format!("docker_embed! `{field}` must not contain whitespace (got `{value}`)"),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> MacroInput {
        syn::parse_str(input).expect("parse docker_embed! invocation")
    }

    fn script_for(input: &str) -> String {
        let parsed = parse(input);
        let norm = Normalized::validate(&parsed).expect("validate");
        generate_tokens(&norm, None).to_string()
    }

    /// Whitespace-insensitive contains: token-stream rendering puts
    /// spaces between every token, DSL text does not.
    fn has(haystack: &str, needle: &str) -> bool {
        let flat = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        flat(haystack).contains(&flat(needle))
    }

    #[test]
    fn defaults_generate_example_shaped_script() {
        let script = script_for(r#"context: "container""#);
        // No host env is inherited by default: the default tag bakes
        // the package name as a literal (see Normalized::validate).
        assert!(!has(&script, "INHERIT_ENV [CARGO_PKG_NAME]"), "{script}");
        assert!(!has(&script, "env:CARGO_PKG_NAME"), "{script}");
        assert!(
            has(&script, "CONST $CONTEXT_DIR: STRING = \"container\""),
            "{script}"
        );
        assert!(
            has(&script, "CONST $DEST_SEGMENT: STRING = \"dist\""),
            "{script}"
        );
        assert!(
            has(&script, "PATH_JOIN($CONTEXT_DIR, \"Dockerfile\")"),
            "{script}"
        );
        assert!(has(&script, "IS_EXEC(\"docker\")"), "{script}");
        assert!(
            has(&script, "\"type=local,dest={{ $DIST_DIR }}\""),
            "{script}"
        );
        assert!(has(&script, "-docker-embed-assets\""), "{script}");
        // Literal-head COPY source: bare multi-token path, templated segment.
        assert!(
            has(
                &script,
                "COPY --from-workspace LOCAL \"container/{{ $DEST_SEGMENT }}\" \"{{ $DEST_SEGMENT }}\""
            ),
            "{script}"
        );
        assert!(has(&script, ".docker-embed-export"), "{script}");
        // No asserts requested: the DSL loop still exists, over an empty map.
        assert!(has(&script, "CONST $ASSERTS: MAP<ANY> = {}"), "{script}");
    }

    #[test]
    fn multi_segment_hyphenated_context_stays_bare_in_copy_source() {
        let script = script_for(r#"name: SiteAssets, context: "crates/my-app/docker""#);
        assert!(
            has(
                &script,
                "COPY --from-workspace LOCAL \"crates/my-app/docker/{{ $DEST_SEGMENT }}\" \"{{ $DEST_SEGMENT }}\""
            ),
            "{script}"
        );
        assert!(has(&script, "\"crates/my-app/docker\""), "{script}");
        assert!(has(&script, "-docker-embed-siteassets\""), "{script}");
    }

    #[test]
    fn optional_fields_render_in_order() {
        let script = script_for(
            r#"context: "ct",
               out_dir: "staged",
               dockerfile: "Dockerfile.dev",
               dest: "out",
               build_args: ["VERSION={{ env:CARGO_PKG_VERSION }}", "PLAIN=1"],
               inherit_env: [CARGO_PKG_VERSION, CARGO_PKG_NAME],
               target: "export",
               platform: "linux/amd64",
               docker_args: ["--pull"],
               assert_contains: ("index.html", "<div id=\"root\">")"#,
        );
        // User-listed inherits keep their listed order, deduplicated.
        assert!(
            has(&script, "INHERIT_ENV [CARGO_PKG_VERSION, CARGO_PKG_NAME]"),
            "{script}"
        );
        assert!(
            has(&script, "PATH_JOIN($CONTEXT_DIR, \"Dockerfile.dev\")"),
            "{script}"
        );
        assert!(
            has(&script, "CONST $DEST_SEGMENT: STRING = \"out\""),
            "{script}"
        );
        assert!(has(&script, "\"--platform\""), "{script}");
        assert!(has(&script, "\"linux/amd64\""), "{script}");
        assert!(has(&script, "\"--target\""), "{script}");
        assert!(has(&script, "\"export\""), "{script}");
        assert!(
            has(&script, "\"VERSION={{ env:CARGO_PKG_VERSION }}\""),
            "{script}"
        );
        assert!(has(&script, "\"--pull\""), "{script}");
        assert!(
            has(&script, "READ \"{{ $DEST_SEGMENT }}/{{ $file }}\""),
            "{script}"
        );
        assert!(
            has(&script, "ASSERT_CONTAINS $body \"{{ $needle }}\""),
            "{script}"
        );
        assert!(
            has(&script, "\"index.html\": \"<div id=\\\"root\\\">\""),
            "{script}"
        );
    }

    #[test]
    fn validation_rejects_bad_paths() {
        for (input, needle) in [
            (r#"context: "/abs""#, "must be relative"),
            (r#"context: "../x""#, "`..`"),
            (r#"context: "a\\b""#, "forward slashes"),
            (r#"context: "ok", dest: "a/b""#, "single path segment"),
            (r#"context: "ok", dest: "..""#, "`..`"),
            (r#"context: "ok", dest: """#, "must not be empty"),
            (r#"context: "ok", out_dir: "../prebuilt""#, "`..`"),
            (r#"context: "ok", tag: "has space""#, "whitespace"),
            (
                r#"context: "ok", inherit_env: ["NOT VALID"]"#,
                "not a valid",
            ),
        ] {
            let parsed = parse(input);
            let err = Normalized::validate(&parsed)
                .err()
                .unwrap_or_else(|| panic!("expected validation error for {input}"));
            assert!(
                err.to_string().contains(needle),
                "{input}: error `{err}` should mention `{needle}`"
            );
        }
    }

    #[test]
    fn parse_rejects_duplicates_unknowns_and_missing_context() {
        for (input, needle) in [
            (r#"context: "a", context: "b""#, "duplicate `context`"),
            (
                r#"context: "a", wat: "b""#,
                "unknown docker_embed! field `wat`",
            ),
            (r#"name: Assets"#, "manifest-relative Docker build context"),
            (
                r#"context: "a", build_args: ["x"], build_args: []"#,
                "duplicate `build_args`",
            ),
        ] {
            let err: syn::Error = syn::parse_str::<MacroInput>(input)
                .err()
                .unwrap_or_else(|| panic!("expected parse error for {input}"));
            assert!(
                err.to_string().contains(needle),
                "{input}: error `{err}` should mention `{needle}`"
            );
        }
    }

    #[test]
    fn script_is_location_independent() {
        // OxDock fingerprints the raw script text, so no
        // location-specific literal (workspace prefix, manifest
        // path) may appear in it: vendored staging hashes must
        // validate in workspace, packaged, and registry builds
        // alike. The manifest root is pinned via env instead.
        let script = script_for(r#"context: "container""#);
        assert!(!script.contains("WORKDIR_PREFIX"), "{script}");
        assert!(!script.contains("WORKDIR"), "{script}");
        assert!(
            has(
                &script,
                "[bool:false] COPY --from-workspace LOCAL \"container/{{ $DEST_SEGMENT }}\""
            ),
            "{script}"
        );
        assert!(
            has(
                &script,
                "COPY --from-workspace LOCAL \"{{ $DIST_DIR }}\" \"{{ $DEST_SEGMENT }}\""
            ),
            "{script}"
        );
        // Docker exports outside the context, at the crate root.
        assert!(
            has(&script, "PATH_JOIN(\".docker-embed\", $DEST_SEGMENT)"),
            "{script}"
        );
    }

    #[test]
    fn tracked_inputs_cover_context_but_skip_ignored() {
        let root =
            std::env::temp_dir().join(format!("docker-embed-track-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let context = root.join("container");
        std::fs::create_dir_all(context.join("sub")).expect("mkdir sub");
        std::fs::create_dir_all(context.join("node_modules")).expect("mkdir node_modules");
        std::fs::write(context.join("a.txt"), b"a").expect("write a");
        std::fs::write(context.join("sub/b.txt"), b"b").expect("write b");
        std::fs::write(context.join("node_modules/big.txt"), b"x").expect("write big");
        std::fs::write(
            context.join("huge.bin"),
            vec![0u8; (MAX_TRACKED_FILE_BYTES + 1) as usize],
        )
        .expect("write huge");
        std::fs::write(root.join(".gitignore"), "node_modules\n").expect("write gitignore");

        let parsed = parse(r#"context: "container""#);
        let norm = Normalized::validate(&parsed).expect("validate");
        let tokens = tracked_inputs_in(&norm, &parsed.name, &root).to_string();
        let _ = std::fs::remove_dir_all(&root);

        assert!(tokens.contains("a.txt"), "{tokens}");
        assert!(tokens.contains("b.txt"), "{tokens}");
        assert!(tokens.contains("include_bytes"), "{tokens}");
        assert!(!tokens.contains("node_modules"), "{tokens}");
        assert!(!tokens.contains("huge.bin"), "{tokens}");
    }

    #[test]
    fn multiple_assertions_list_form_and_single_form_compat() {
        let script = script_for(
            r#"context: "ct",
               assert_contains: [("index.html", "<div id=\"root\">"), ("data.txt", "hello")]"#,
        );
        // One ASSERT_CONTAINS statement in a FOR loop over the map.
        assert_eq!(script.matches("ASSERT_CONTAINS").count(), 1, "{script}");
        assert!(
            has(&script, "FOR $file: STRING, $needle: STRING IN $ASSERTS"),
            "{script}"
        );
        assert!(
            has(&script, "\"index.html\": \"<div id=\\\"root\\\">\""),
            "{script}"
        );
        assert!(has(&script, "\"data.txt\": \"hello\""), "{script}");

        // Single-pair form remains accepted.
        let single = script_for(r#"context: "ct", assert_contains: ("a.txt", "x")"#);
        assert_eq!(single.matches("ASSERT_CONTAINS").count(), 1, "{single}");
        assert!(has(&single, "\"a.txt\": \"x\""), "{single}");
    }

    #[test]
    fn defaults_name_to_assets() {
        let script = script_for(r#"context: "container""#);
        assert!(has(&script, "-docker-embed-assets\""), "{script}");
    }

    #[test]
    fn fingerprint_files_come_from_dockerfile_copy_sources() {
        use std::fs;
        let base = std::env::temp_dir().join(format!(
            "docker-embed-fingerprint-files-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        for rel in [
            "frontend/a.txt",
            "frontend/node_modules/big.txt",
            "frontend/staging/y",
            "nested/Cargo.toml",
            "nested/src/lib.rs",
            "rust/notes.txt",
            "single.txt",
            "notes.txt",
            "extra.txt",
            "unreferenced.txt",
        ] {
            let path = base.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
        }
        fs::write(base.join(".gitignore"), "node_modules\n").unwrap();
        fs::write(
            base.join("Dockerfile"),
            "FROM scratch AS other\n\
             COPY frontend .\n\
             COPY --from=other ignored.bin /x\n\
             COPY [\"single.txt\", \"/y\"]\n\
             COPY notes.txt \\\n\
                  extra.txt /z\n\
             ADD rust/notes.txt /w\n\
             COPY nested /n\n",
        )
        .unwrap();
        let skip = base.join("frontend/staging");
        let ignores = IgnoreRules::load(&base, &base);
        let files = fingerprint_files(&base, &base.join("Dockerfile"), &skip, &ignores);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(
            files,
            [
                "extra.txt",
                "frontend/a.txt",
                "notes.txt",
                "rust/notes.txt",
                "single.txt"
            ]
        );
    }

    #[test]
    fn shell_tokenizer_keeps_empty_quotes_and_rejects_unterminated() {
        assert_eq!(
            tokenize_shell("copy \"\" 'a b' c"),
            Some(vec![
                "copy".to_string(),
                "".to_string(),
                "a b".to_string(),
                "c".to_string()
            ])
        );
        assert_eq!(tokenize_shell("copy \"unterminated"), None);
        assert_eq!(tokenize_shell("copy 'unterminated"), None);
    }

    #[test]
    fn dot_context_normalizes_to_crate_root() {
        let input = parse(r#"context: ".", dockerfile: "container/Dockerfile""#);
        let norm = Normalized::validate(&input).expect("dot context validates");
        assert_eq!(norm.context, "");
        assert_eq!(norm.dockerfile, "container/Dockerfile");
    }
}
