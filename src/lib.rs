//! Build any Dockerfile at compile time and embed its exported
//! artifact tree into your Rust binary.
//!
//! [`docker_embed!`](docker_embed) is a thin, parameterized wrapper
//! around OxDock's `oxdock_embed!`: at `cargo build` time it runs
//! `docker build --output type=local` against your build context,
//! copies only the exported tree into OxDock's fingerprinted snapshot
//! staging (`prebuilt/` by default), and bakes every staged file into
//! the binary behind a generated `get`/`iter` accessor. OxDock remains
//! the backend — fingerprinting, caching, staging, and codegen are all
//! OxDock's; this crate only generates the script and guards the
//! footguns (stale-export deletion, `dest` shape) that the raw example
//! pipeline leaves to each user.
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
//!     // Keys are `<context>/<dest>/…` paths inside the binary.
//!     let index = SiteAssets::get("container/dist/index.html").unwrap();
//!     assert!(!index.data.is_empty());
//! }
//! ```
//!
//! Pair it with a one-line `build.rs` so Cargo re-runs the expansion
//! when non-Rust inputs change:
//!
//! ```rust,ignore
//! fn main() {
//!     docker_embed::watch("container");
//! }
//! ```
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
/// that editing any file inside it (Dockerfile, frontend sources,
/// WASM crates, …) re-runs your crate's compilation — and with it the
/// `docker_embed!` expansion, which then decides via OxDock's own
/// fingerprint whether Docker actually needs to re-run. Without this,
/// Cargo reports the crate "fresh" and keeps stale embedded assets,
/// because container inputs are not rustc inputs.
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
