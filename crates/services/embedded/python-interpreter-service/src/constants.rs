//! Crate-wide constants: the canonical container file
//! and the target triples whose Python assets this
//! crate can fetch. Kept in their own module so the
//! allowlist is found at a glance instead of hunted
//! for in the runtime code.

/// The canonical parameterized Python container file,
/// embedded so caller build scripts can materialize it
/// without a workspace checkout path.
pub(crate) const CONTAINER_DOCKERFILE: &str = include_str!("../embedded-app/Dockerfile");

/// The canonical container setup script (OxDock DSL),
/// embedded and materialized next to the Dockerfile: the
/// step-by-step build the Dockerfile bootstraps OxDock for.
pub(crate) const CONTAINER_SETUP_OXFILE: &str = include_str!("../embedded-app/setup.oxfile");

/// `python-build-standalone` triples with an
/// `install_only_stripped` asset this crate's container
/// can fetch (`windows-gnu` targets map to their `-msvc`
/// asset in [`crate::publish_python_triple`] before
/// validation).
pub const SUPPORTED_PYTHON_TRIPLES: &[&str] = &[
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "armv7-unknown-linux-gnueabihf",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
];
