//! Shared traits for services that serve `docker-embed` assets.
//!
//! Service crates depend on this crate instead of each defining
//! their own accessor surface, so a generated accessor type can be
//! registered with any of them the same way. Deliberately
//! dependency-free: it names only the asset shape and the lookup
//! trait every service needs.

use std::borrow::Cow;

/// One embedded file, detached from the generated accessor type.
pub struct Asset {
    /// File bytes (borrowed from the binary's static tables).
    pub data: Cow<'static, [u8]>,
    /// SHA-256 stamped by OxDock at compile time; HTTP services
    /// typically surface it as the response `ETag`.
    pub sha256: [u8; 32],
}

/// The surface a service needs from a `docker_embed!`-generated
/// accessor struct. Keys are always full staged keys, including the
/// serve prefix (e.g. `"dist/index.html"`).
pub trait EmbeddedAssets {
    /// Look up one asset by full staged key; `None` on a miss.
    fn get(key: &str) -> Option<Asset>;
}
