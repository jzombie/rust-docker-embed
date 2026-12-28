//! Crate-wide constants, kept in their own module so
//! they are found at a glance instead of hunted for in
//! the serving/proxy code.

/// Maximum request body (in bytes) the reverse-proxy
/// fallback buffers before forwarding it upstream:
/// bodies past this limit are rejected while reading.
#[cfg(feature = "proxy")]
pub(crate) const MAX_PROXY_BODY_BYTES: usize = 64 * 1024 * 1024;
