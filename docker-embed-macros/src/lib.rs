//! Proc-macro implementation behind `docker_embed!`.
//!
//! The macro parses a small, fixed-shape parameter set, validates it,
//! and generates a single `::docker_embed::oxdock_embed!` invocation
//! whose `script:` is a *string literal* containing the whole OxDock
//! DSL program.
//!
//! Why a literal script instead of forwarding braced DSL tokens?
//! OxDock rebuilds DSL text from braced token streams using source
//! spans (`script_from_braced_tokens`), which is exactly right when a
//! human writes the script in their own file — but a wrapper macro's
//! synthesized tokens carry definition-site spans and fuse
//! unpredictably. A literal script sidesteps the token walker: OxDock
//! parses plain text, so generated paths such as
//! `my-container/{{ $DEST_SEGMENT }}` reach the fingerprint walker
//! verbatim, including multi-segment and hyphenated context paths.
//!
//! The generated script is the extracted core of the
//! `rust-docker-inject-example` pipeline:
//!
//! 1. probe for the `docker` CLI under `WORKSPACE SYSTEM` and fail the
//!    compile with an actionable message when it is missing;
//! 2. under `WORKSPACE LOCAL`, delete the previous export directory —
//!    but only when it carries the `.docker-embed-export` sentinel
//!    marker this macro writes after every successful build, so a
//!    misconfigured `dest` can never `rm -rf` a source directory;
//! 3. `docker build --output type=local,dest=<context>/<dest>` against
//!    the real checkout (BuildKit exports the target stage's
//!    filesystem — the Dockerfile contract is a final pure `scratch`
//!    export stage, or `--target` naming one);
//! 4. write the sentinel marker into the export, then copy *only* the
//!    artifact tree into the OxDock snapshot under
//!    `<context>/<dest>/…` keys, strip the marker back out, and
//!    optionally assert the exported tree contains an expected file.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token};
use syn::{bracketed, parenthesized};

/// File written into the persistent export directory after a
/// successful Docker build. Its presence is what licenses a later run
/// to delete that directory; it is stripped from the snapshot so it
/// never reaches the embedded asset table.
const MARKER_FILE: &str = ".docker-embed-export";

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
    let script = generate_script(&norm);
    let name = &input.name;
    let name_span = name.span();
    let out_dir = LitStr::new(&norm.out_dir, input.out_dir_span());
    let script_lit = LitStr::new(&script, name_span);
    // Absolute path through the facade crate: consumers depend only on
    // `docker-embed`, which re-exports `oxdock_embed!`.
    Ok(quote! {
        ::docker_embed::oxdock_embed! {
            name: #name,
            out_dir: #out_dir,
            script: #script_lit
        }
    })
}

/// Parsed `docker_embed!` invocation. Fields may appear in any order,
/// each at most once; unknown or duplicate fields are hard errors.
struct MacroInput {
    /// Generated asset struct name. Defaults to `Assets`.
    name: Ident,
    name_seen: bool,
    /// Manifest-relative Docker build context directory. Required.
    context: Option<LitStr>,
    /// OxDock staging directory (manifest-relative). Default `prebuilt`.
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
    /// Deduplicated, `CARGO_PKG_NAME` first.
    inherit_env: Vec<String>,
    assert_contains: Vec<(String, String)>,
    /// Manifest directory relative to the root OxDock resolves
    /// `WORKSPACE LOCAL` against (git root, else manifest dir), when
    /// the two differ — emitted as a `WORKDIR` prefix so
    /// manifest-relative paths work for workspace-member crates.
    local_workdir: Option<String>,
}

impl Normalized {
    fn validate(input: &MacroInput) -> syn::Result<Self> {
        let context_lit = input.context.as_ref().expect("parser requires context");
        let context = normalize_rel_path(&context_lit.value(), context_lit.span(), "context")?;

        let (out_dir, _out_span) = match &input.out_dir {
            Some(lit) => (
                normalize_rel_path(&lit.value(), lit.span(), "out_dir")?,
                lit.span(),
            ),
            None => ("prebuilt".to_string(), context_lit.span()),
        };

        let dockerfile = match &input.dockerfile {
            Some(lit) => normalize_rel_path(&lit.value(), lit.span(), "dockerfile")?,
            None => "Dockerfile".to_string(),
        };

        let dest = match &input.dest {
            Some(lit) => {
                let dest = normalize_rel_path(&lit.value(), lit.span(), "dest")?;
                if dest.contains('/') {
                    return err(
                        lit.span(),
                        format!(
                            "docker_embed! `dest` must be a single path segment \
                             under the context (got `{dest}`); the export \
                             directory lives at <context>/<dest>"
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
            None => format!(
                "{{{{ env:CARGO_PKG_NAME }}}}-docker-embed-{}",
                input.name.to_string().to_lowercase()
            ),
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

        let mut inherit_env = vec!["CARGO_PKG_NAME".to_string()];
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
            local_workdir: local_workdir_prefix(),
        })
    }
}

/// The directory OxDock's `discover_workspace_root` will resolve
/// `WORKSPACE LOCAL` against for the crate being compiled,
/// replicating its precedence: `$OXDOCK_WORKSPACE_ROOT` when set to
/// an absolute path, else the nearest ancestor containing a `.git`
/// entry (the git root), else the manifest directory itself.
fn oxdock_local_root(manifest_dir: &Path) -> PathBuf {
    if let Ok(root) = std::env::var("OXDOCK_WORKSPACE_ROOT") {
        let root = PathBuf::from(root);
        if root.is_absolute() {
            return root;
        }
    }
    for ancestor in manifest_dir.ancestors() {
        if ancestor.join(".git").exists() {
            return ancestor.to_path_buf();
        }
    }
    manifest_dir.to_path_buf()
}

/// Manifest directory relative to OxDock's LOCAL root, when they
/// differ (the usual case for a workspace-member crate inside a git
/// repository). Emitted as a `WORKDIR` prefix in the generated
/// script's LOCAL section: execution then resolves manifest-relative
/// paths under the crate directory, while the fingerprinted COPY
/// source stays manifest-relative — which is the root OxDock's
/// fingerprint walker resolves tracked inputs against. When the
/// crate is the LOCAL root itself (root-package crates), there is
/// nothing to emit.
fn local_workdir_prefix() -> Option<String> {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR")?);
    let root = oxdock_local_root(&manifest_dir);
    relative_workdir(&manifest_dir, &root)
}

fn relative_workdir(manifest_dir: &Path, local_root: &Path) -> Option<String> {
    let relative = manifest_dir.strip_prefix(local_root).ok()?;
    if relative.as_os_str().is_empty() {
        return None;
    }
    let joined = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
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

/// Reject literal whitespace outside `{{ ... }}` templates — a tag,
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

/// Escape a value for embedding inside a double-quoted OxDock DSL
/// string literal. Templates (`{{ ... }}`) pass through untouched so
/// `{{ env:NAME }}` expansion keeps working.
fn escape_dsl_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn generate_script(norm: &Normalized) -> String {
    let mut s = String::new();
    s.push_str(&format!("INHERIT_ENV [{}]\n", norm.inherit_env.join(", ")));
    s.push_str("IMPORT [STD]\n\n");
    s.push_str(&format!(
        "CONST $CONTEXT_DIR: STRING = \"{}\"\n",
        escape_dsl_string(&norm.context)
    ));
    s.push_str(&format!(
        "CONST $DEST_SEGMENT: STRING = \"{}\"\n",
        escape_dsl_string(&norm.dest)
    ));
    s.push_str("CONST $DIST_DIR: STRING = PATH_JOIN($CONTEXT_DIR, $DEST_SEGMENT)\n");
    s.push_str(&format!(
        "CONST $DOCKERFILE_PATH: STRING = PATH_JOIN($CONTEXT_DIR, \"{}\")\n",
        escape_dsl_string(&norm.dockerfile)
    ));
    s.push_str("CONST $MARKER_FILE: STRING = \"");
    s.push_str(MARKER_FILE);
    s.push_str("\"\n\n");

    s.push_str("WORKSPACE SYSTEM\n");
    s.push_str("LET $has_docker: BOOL = IS_EXEC(\"docker\")\n");
    s.push_str("IF !$has_docker {\n");
    s.push_str("    FAIL \"docker not found on PATH: install Docker Desktop or Docker Engine (and start it), then rebuild\"\n");
    s.push_str("}\n\n");

    // Persistent export directory in the real checkout: the Docker
    // build writes here, and only this tree is copied into the
    // snapshot below. Deletion is sentinel-gated (see crate docs).
    s.push_str("WORKSPACE LOCAL\n");
    // Workspace-member crates: OxDock resolves LOCAL against the
    // git/workspace root, so descend into this crate's directory
    // first. The snapshot COPY below keeps manifest-relative paths,
    // which is what the fingerprint walker resolves against.
    if let Some(prefix) = &norm.local_workdir {
        s.push_str(&format!("WORKDIR \"{}\"\n", escape_dsl_string(prefix)));
    }
    s.push_str("LET $has_dist: BOOL = IS_DIR($DIST_DIR)\n");
    s.push_str("IF $has_dist {\n");
    s.push_str("    LET $has_marker: BOOL = IS_FILE(PATH_JOIN($DIST_DIR, $MARKER_FILE))\n");
    s.push_str("    IF !$has_marker {\n");
    s.push_str("        FAIL \"refusing to delete {{ $DIST_DIR }} before the docker build: it has no .docker-embed-export marker, so docker-embed did not produce it. Delete it manually if that is intended, then rebuild\"\n");
    s.push_str("    }\n");
    s.push_str("    REMOVE --recursive {{ $DIST_DIR }}\n");
    s.push_str("}\n\n");

    // Build in Docker; BuildKit exports the target stage's filesystem
    // (the Dockerfile's final stage by default) into the dest dir.
    // No container is left running.
    let mut argv: Vec<String> = vec![
        "\"docker\"".to_string(),
        "\"build\"".to_string(),
        "\"--output\"".to_string(),
        "\"type=local,dest={{ $DIST_DIR }}\"".to_string(),
        "\"-t\"".to_string(),
        format!("\"{}\"", escape_dsl_string(&norm.tag)),
    ];
    if let Some(platform) = &norm.platform {
        argv.push("\"--platform\"".to_string());
        argv.push(format!("\"{}\"", escape_dsl_string(platform)));
    }
    if let Some(target) = &norm.target {
        argv.push("\"--target\"".to_string());
        argv.push(format!("\"{}\"", escape_dsl_string(target)));
    }
    for arg in &norm.build_args {
        argv.push("\"--build-arg\"".to_string());
        argv.push(format!("\"{}\"", escape_dsl_string(arg)));
    }
    for arg in &norm.docker_args {
        argv.push(format!("\"{}\"", escape_dsl_string(arg)));
    }
    argv.push("\"-f\"".to_string());
    argv.push("\"{{ $DOCKERFILE_PATH }}\"".to_string());
    argv.push("\"{{ $CONTEXT_DIR }}\"".to_string());

    s.push_str("RUN [\n");
    for (i, element) in argv.iter().enumerate() {
        let comma = if i + 1 < argv.len() { "," } else { "" };
        s.push_str(&format!("    {element}{comma}\n"));
    }
    s.push_str("]\n\n");

    s.push_str(
        "WRITE {{ $DIST_DIR }}/{{ $MARKER_FILE }} \
         \"generated by docker-embed after a successful docker build; \
         safe to delete (rebuild regenerates it)\"\n\n",
    );

    // Only the artifact tree enters the snapshot. The COPY source is
    // templated on the dest segment on purpose: OxDock's fingerprint
    // walker tracks the literal directory head of the source
    // (`<context>/`), so editing any Docker input re-runs this script
    // — a plain `<context>/<dest>` source would track only the
    // previous build's outputs (circular), and a bare `RUN docker`
    // is opaque to the fingerprint.
    s.push_str("WORKSPACE SNAPSHOT\n");
    match &norm.local_workdir {
        Some(prefix) => {
            // `COPY --from-workspace LOCAL` resolves its source from
            // the LOCAL root (git/workspace root), ignoring the
            // WORKDIR above — so the real copy needs the prefix. But
            // OxDock's fingerprint walker resolves tracked COPY
            // sources against the *manifest* directory, where the
            // prefixed path does not exist and would hash as a
            // constant missing marker (edits would never invalidate).
            // The guarded-off copy below is never executed; it exists
            // purely so the walker tracks the manifest-relative
            // context tree. The real copy after it does the work.
            s.push_str(&format!(
                "[bool:false] COPY --from-workspace LOCAL {}/{{{{ $DEST_SEGMENT }}}} {{{{ $DIST_DIR }}}}\n",
                norm.context
            ));
            s.push_str(&format!(
                "COPY --from-workspace LOCAL {}/{}/{{{{ $DEST_SEGMENT }}}} {{{{ $DIST_DIR }}}}\n",
                prefix, norm.context
            ));
        }
        None => {
            s.push_str(&format!(
                "COPY --from-workspace LOCAL {}/{{{{ $DEST_SEGMENT }}}} {{{{ $DIST_DIR }}}}\n",
                norm.context
            ));
        }
    }
    s.push_str("REMOVE {{ $DIST_DIR }}/{{ $MARKER_FILE }}\n");

    for (i, (file, needle)) in norm.assert_contains.iter().enumerate() {
        s.push_str(&format!(
            "\nLET $assert_body_{i}: STRING = READ \"{{{{ $DIST_DIR }}}}/{}\"\n",
            escape_dsl_string(file)
        ));
        s.push_str(&format!(
            "ASSERT_CONTAINS $assert_body_{i} \"{}\"\n",
            escape_dsl_string(needle)
        ));
    }

    s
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
        generate_script(&norm)
    }

    #[test]
    fn defaults_generate_example_shaped_script() {
        let script = script_for(r#"context: "container""#);
        assert!(script.contains("INHERIT_ENV [CARGO_PKG_NAME]"), "{script}");
        assert!(
            script.contains("CONST $CONTEXT_DIR: STRING = \"container\""),
            "{script}"
        );
        assert!(
            script.contains("CONST $DEST_SEGMENT: STRING = \"dist\""),
            "{script}"
        );
        assert!(
            script.contains("PATH_JOIN($CONTEXT_DIR, \"Dockerfile\")"),
            "{script}"
        );
        assert!(script.contains("IS_EXEC(\"docker\")"), "{script}");
        assert!(
            script.contains("\"type=local,dest={{ $DIST_DIR }}\""),
            "{script}"
        );
        assert!(
            script.contains("\"{{ env:CARGO_PKG_NAME }}-docker-embed-assets\""),
            "{script}"
        );
        // Literal-head COPY source: bare multi-token path, templated segment.
        assert!(
            script.contains(
                "COPY --from-workspace LOCAL container/{{ $DEST_SEGMENT }} {{ $DIST_DIR }}"
            ),
            "{script}"
        );
        assert!(script.contains(".docker-embed-export"), "{script}");
        assert!(!script.contains("ASSERT_CONTAINS"), "{script}");
    }

    #[test]
    fn multi_segment_hyphenated_context_stays_bare_in_copy_source() {
        let script = script_for(r#"name: SiteAssets, context: "crates/my-app/docker""#);
        assert!(
            script.contains(
                "COPY --from-workspace LOCAL crates/my-app/docker/{{ $DEST_SEGMENT }} {{ $DIST_DIR }}"
            ),
            "{script}"
        );
        assert!(script.contains("\"crates/my-app/docker\""), "{script}");
        assert!(script.contains("-docker-embed-siteassets\""), "{script}");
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
        // CARGO_PKG_NAME is always first and deduplicated.
        assert!(
            script.contains("INHERIT_ENV [CARGO_PKG_NAME, CARGO_PKG_VERSION]"),
            "{script}"
        );
        assert!(
            script.contains("PATH_JOIN($CONTEXT_DIR, \"Dockerfile.dev\")"),
            "{script}"
        );
        assert!(
            script.contains("CONST $DEST_SEGMENT: STRING = \"out\""),
            "{script}"
        );
        assert!(script.contains("\"--platform\""), "{script}");
        assert!(script.contains("\"linux/amd64\""), "{script}");
        assert!(script.contains("\"--target\""), "{script}");
        assert!(script.contains("\"export\""), "{script}");
        assert!(
            script.contains("\"VERSION={{ env:CARGO_PKG_VERSION }}\""),
            "{script}"
        );
        assert!(script.contains("\"--pull\""), "{script}");
        assert!(
            script.contains("READ \"{{ $DIST_DIR }}/index.html\""),
            "{script}"
        );
        assert!(
            script.contains("ASSERT_CONTAINS $assert_body_0 \"<div id=\\\"root\\\">\""),
            "{script}"
        );
    }

    #[test]
    fn dsl_string_escaping() {
        assert_eq!(escape_dsl_string("plain"), "plain");
        assert_eq!(escape_dsl_string("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
        // Templates survive for OxDock expansion.
        assert_eq!(escape_dsl_string("{{ env:FOO }}-x"), "{{ env:FOO }}-x");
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
    fn relative_workdir_for_member_crates() {
        let root = Path::new("/repo");
        assert_eq!(relative_workdir(Path::new("/repo"), root), None);
        assert_eq!(
            relative_workdir(Path::new("/repo/examples/vite-react"), root),
            Some("examples/vite-react".to_string())
        );
        assert_eq!(
            relative_workdir(Path::new("/repo/crates/my-app"), root),
            Some("crates/my-app".to_string())
        );
        // Manifest outside the LOCAL root: no prefix we could emit.
        assert_eq!(relative_workdir(Path::new("/elsewhere/app"), root), None);
    }

    #[test]
    fn local_workdir_prefix_rendered_in_local_section() {
        let parsed = parse(r#"context: "container""#);
        let mut norm = Normalized::validate(&parsed).expect("validate");
        norm.local_workdir = Some("examples/vite-react".to_string());
        let script = generate_script(&norm);
        let local_at = script.find("WORKSPACE LOCAL").expect("LOCAL section");
        let workdir_at = script
            .find("WORKDIR \"examples/vite-react\"")
            .expect("WORKDIR prefix");
        assert!(local_at < workdir_at, "{script}");
        // The guarded-off anchor copy stays manifest-relative for
        // the fingerprint walker; the real copy carries the prefix
        // because --from-workspace resolves from the LOCAL root.
        assert!(
            script
                .contains("[bool:false] COPY --from-workspace LOCAL container/{{ $DEST_SEGMENT }}"),
            "{script}"
        );
        assert!(
            script.contains(
                "COPY --from-workspace LOCAL examples/vite-react/container/{{ $DEST_SEGMENT }}"
            ),
            "{script}"
        );
    }

    #[test]
    fn multiple_assertions_list_form_and_single_form_compat() {
        let script = script_for(
            r#"context: "ct",
               assert_contains: [("index.html", "<div id=\"root\">"), ("data.txt", "hello")]"#,
        );
        assert_eq!(script.matches("ASSERT_CONTAINS").count(), 2, "{script}");
        assert!(
            script.contains("LET $assert_body_0: STRING = READ \"{{ $DIST_DIR }}/index.html\""),
            "{script}"
        );
        assert!(
            script.contains("LET $assert_body_1: STRING = READ \"{{ $DIST_DIR }}/data.txt\""),
            "{script}"
        );
        assert!(
            script.contains("ASSERT_CONTAINS $assert_body_1 \"hello\""),
            "{script}"
        );

        // Single-pair form remains accepted.
        let single = script_for(r#"context: "ct", assert_contains: ("a.txt", "x")"#);
        assert_eq!(single.matches("ASSERT_CONTAINS").count(), 1, "{single}");
    }

    #[test]
    fn defaults_name_to_assets() {
        let script = script_for(r#"context: "container""#);
        assert!(script.contains("-docker-embed-assets\""), "{script}");
    }
}
