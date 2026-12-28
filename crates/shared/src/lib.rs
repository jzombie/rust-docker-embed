//! Shared definitions for docker-embed.
//!
//! This crate is the single definition of every name the rest of
//! the workspace agrees on:
//!
//! - `SCRATCH_DIR`: per-crate directory `docker build` exports
//!   into (`.docker-embed/`).
//! - `DEFAULT_OUT_DIR`: staging directory the exported tree is
//!   copied into between builds (`container-artifacts/`), and the
//!   `docker_embed!` default for `out_dir:`.
//! - `MARKER_FILE`: sentinel written into a scratch export after
//!   a successful build; its presence licenses deleting the
//!   export, and it is stripped before embedding.
//! - `IMAGE_TAG_MARKER`: substring every default image tag
//!   carries (`<package>-docker-embed-<name>`).
//! - The [`endpoints`] module: runner endpoint mapping
//!   (`-p`/`--listen` parsing, `std`-only socket binding,
//!   proxying to spawned children), shared by the facade
//!   and the service crates so none of them pull a
//!   networking stack for port assignment.
//!
//! The proc-macro crate cannot export constants to its callers,
//! and the facade crate cannot be a dependency of the macro
//! crate, so the definitions live here for both to share. Docs,
//! templates, and downstream `docker_embed!` invocations still
//! spell the names out; they must match these values.

/// Runner endpoint mapping: Docker-style `-p`/`--listen`
/// values, physical socket binding, and forwarding to
/// spawned children. Pure `std`; see the module docs.
pub mod endpoints;

/// Per-crate scratch export directory.
///
/// `docker build --output type=local` writes the exported stage
/// here, at the crate root and outside the Docker context, so
/// build output never counts as a changed context input.
pub const SCRATCH_DIR: &str = ".docker-embed";

/// Default staging directory for the exported tree.
///
/// This is the `docker_embed!` default for `out_dir:` and the
/// directory `clean` removes alongside the scratch export.
pub const DEFAULT_OUT_DIR: &str = "container-artifacts";

/// Sentinel file written into the scratch export after a
/// successful Docker build.
///
/// Its presence is what licenses a later run to delete that
/// directory; it is stripped from the snapshot so it never
/// reaches the embedded asset table.
pub const MARKER_FILE: &str = ".docker-embed-export";

/// Marker substring in every default image tag.
///
/// Default tags look like `<package>-docker-embed-<name>`; the
/// clean command matches build images by this substring.
pub const IMAGE_TAG_MARKER: &str = "-docker-embed-";

/// Scratch parent directory for a staging directory.
///
/// - A single-segment `out_dir` keeps the plain scratch dir:
///   `.docker-embed`.
/// - A nested `out_dir` mirrors its tail under the scratch dir:
///   `container-artifacts/<triple>` scratches into
///   `.docker-embed/<triple>`, so platform-specific payloads
///   never share one scratch slot.
pub fn scratch_dir_for_out_dir(out_dir: &str) -> String {
    match out_dir.split_once('/') {
        Some((_, tail)) => format!("{SCRATCH_DIR}/{tail}"),
        None => SCRATCH_DIR.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_dir_mirrors_nested_out_dir_tail() {
        assert_eq!(
            scratch_dir_for_out_dir("container-artifacts"),
            ".docker-embed"
        );
        assert_eq!(
            scratch_dir_for_out_dir("container-artifacts/x86_64-unknown-linux-gnu"),
            ".docker-embed/x86_64-unknown-linux-gnu"
        );
    }
}
