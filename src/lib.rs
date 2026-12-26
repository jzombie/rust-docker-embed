//! Build any Dockerfile at compile time and embed its exported
//! artifact tree into your Rust binary.
//!
//! [`docker_embed!`](docker_embed) takes the Docker build settings
//! (context directory, optional target stage, build args) and, at
//! `cargo build` time: runs `docker build --output type=local`
//! against your context, copies the exported tree into a staging
//! directory (`prebuilt/` by default) with a hash of the context
//! inputs, and generates a `get`/`iter` accessor that embeds every
//! staged file into the binary as static data.
//!
//! The compile-time scripting, hashing, staging, and code generation
//! are performed by OxDock, a separate library whose small script
//! DSL runs inside proc macros during compilation. You do not write
//! OxDock code to use this crate: this macro generates that script
//! for you, with safety checks (sentinel-gated export cleanup,
//! `dest` validation). Nothing runs at program runtime.
//!
//! # Dockerfile contract
//!
//! `--output type=local` exports the *target stage's filesystem*, so
//! your Dockerfile must end in a pure export stage (or pass
//! `target:` naming one):
//!
//! ```dockerfile
//! FROM scratch AS export
//! COPY --from=build /app/dist/ /
//! ```
//!
//! # Example
//!
//! ```rust,ignore
//! use docker_embed::docker_embed;
//!
//! docker_embed! {
//!     name: SiteAssets,
//!     context: "container",
//!     out_dir: "prebuilt",
//!     build_args: ["VERSION={{ env:CARGO_PKG_VERSION }}"],
//!     inherit_env: [CARGO_PKG_VERSION],
//!     assert_contains: [("index.html", "<div id=\"root\">"), ("robots.txt", "User-agent")],
//! }
//!
//! fn main() {
//!     // Keys are `<dest>/…` paths inside the binary.
//!     let index = SiteAssets::get("dist/index.html").unwrap();
//!     assert!(!index.data.is_empty());
//! }
//! ```
//!
//! The macro emits dependency references to the context files, so
//! editing an existing one re-runs the expansion with no `build.rs`
//! at all. To also catch brand-new files, add a one-line `build.rs`
//! in your crate root (see [`watch`]); the stored fingerprint then
//! decides whether Docker itself re-runs.
//!
//! See the crate README for the full field reference, the caching
//! model, and the list of deliberate non-goals (no runtime container
//! management, no dev-server proxying, no image extraction).

pub use docker_embed_macros::docker_embed;
pub use oxdock::oxdock_embed;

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
