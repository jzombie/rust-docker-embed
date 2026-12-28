#![doc = include_str!("../README.md")]

pub use docker_embed_macros::docker_embed;
pub use docker_embed_shared::{DEFAULT_OUT_DIR, IMAGE_TAG_MARKER, MARKER_FILE, SCRATCH_DIR};
pub use oxdock::oxdock_embed;

/// One embedded file, detached from the generated
/// accessor type.
#[derive(Clone)]
pub struct EmbeddedAsset {
    /// File bytes (borrowed from the binary's static tables).
    pub data: std::borrow::Cow<'static, [u8]>,
    /// SHA-256 stamped by OxDock at compile time.
    pub sha256: [u8; 32],
}

/// Access to a `docker_embed!` declaration's embedded files
/// by path.
///
/// Implemented by every asset struct `docker_embed!`
/// generates, so downstream service crates can accept a
/// caller's asset type directly (for example
/// `PythonInterpreter::instantiate::<Py313>()` or the
/// tiny-http `serve::<Assets>(...)`) instead of making
/// callers adapt `get(...)` themselves.
pub trait EmbeddedAssets {
    /// The embedded file for `path`, or `None` when the
    /// declaration did not embed that file.
    fn embedded_file(path: &str) -> Option<EmbeddedAsset>;

    /// The embedded bytes for `path`, or `None` when the
    /// declaration did not embed that file.
    fn embedded_get(path: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
        Self::embedded_file(path).map(|asset| asset.data)
    }
}

#[cfg(feature = "cli")]
pub mod clean;

#[cfg(feature = "net")]
pub mod endpoints;

use std::path::Path;

/// Emit the `cargo:rerun-if-changed=<path>` line for `path`.
///
/// Call this from your `build.rs` with your Docker build context so
/// Cargo watches the whole directory: edits and brand-new files
/// alike re-run your crate's compilation, and with it the
/// `docker_embed!` expansion, which then decides, via the stored
/// fingerprint of the context inputs, whether Docker itself re-runs.
/// The macro also emits dep-info references to the files that
/// existed at expansion time, so edits rebuild even without this
/// helper; this directory watch is what catches brand-new files.
/// A proc macro cannot emit this directive itself, because Cargo
/// honours it only from build scripts.
pub fn watch<P: AsRef<Path>>(path: P) {
    println!("{}", rerun_if_changed_line(path.as_ref()));
}

/// Format the exact `cargo:rerun-if-changed` directive [`watch`]
/// prints. Exposed for tests and for build scripts that want to
/// compose directives themselves.
pub fn rerun_if_changed_line(path: &Path) -> String {
    format!("cargo:rerun-if-changed={}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_line_is_the_cargo_directive() {
        assert_eq!(
            rerun_if_changed_line(Path::new("container")),
            "cargo:rerun-if-changed=container"
        );
        assert_eq!(
            rerun_if_changed_line(Path::new("crates/app/docker")),
            "cargo:rerun-if-changed=crates/app/docker"
        );
    }
}
