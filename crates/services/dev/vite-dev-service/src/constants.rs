//! Crate-wide constants, kept in their own module so
//! they are found at a glance instead of hunted for in
//! the container-lifecycle code.

/// Port Vite listens on inside the container, and the
/// inner port a runner mapping exposes it by (`-p
/// 5174:5173` or `-p 0:dev` to reach Vite directly,
/// bypassing the caller's proxy). The host side Docker
/// publishes onto is an internal port this crate reserves;
/// the caller proxies to the handle's published port.
pub const DEFAULT_DEV_PORT: u16 = 5173;
