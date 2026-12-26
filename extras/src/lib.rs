//! Non-core dependency base for `docker-embed`, kept out of the core
//! crate so the embedding macro stays dependency-light. This crate
//! holds no service logic of its own: it re-exports every
//! third-party crate the service crates (and consuming binaries)
//! use, each behind the opt-in feature that pulls it in
//! (`tiny-http`: `axum`, `tokio`, `mime_guess`, `percent-encoding`;
//! `proxy`: `reqwest`, `tokio-tungstenite`, `futures-util`;
//! `muxio-ws`: `axum`, `tokio`, `futures-util`, `futures-executor`,
//! and the three Muxio crates; `vite-dev`: `oxdock`; `cli`/`chrono`/
//! `open`: `clap`/`chrono`/`open`). The service crates depend on
//! this crate for those dependencies, so a consuming binary takes
//! its axum/tokio/clap/etc. types from here instead of declaring
//! them itself.

#[cfg(any(feature = "tiny-http", feature = "muxio-ws"))]
pub use axum;

#[cfg(any(feature = "tiny-http", feature = "muxio-ws"))]
pub use tokio;

#[cfg(feature = "tiny-http")]
pub use mime_guess;

#[cfg(feature = "tiny-http")]
pub use percent_encoding;

#[cfg(feature = "proxy")]
pub use reqwest;

#[cfg(feature = "proxy")]
pub use tokio_tungstenite;

#[cfg(any(feature = "proxy", feature = "muxio-ws"))]
pub use futures_util;

#[cfg(feature = "muxio-ws")]
pub use futures_executor;

#[cfg(feature = "muxio-ws")]
pub use muxio_rpc_service_endpoint;

#[cfg(feature = "muxio-ws")]
pub use muxio_rpc_service_caller;

#[cfg(feature = "muxio-ws")]
pub use muxio_sync_rpc_server;

#[cfg(feature = "vite-dev")]
pub use oxdock;

#[cfg(feature = "cli")]
pub use clap;

#[cfg(feature = "chrono")]
pub use chrono;

#[cfg(feature = "open")]
pub use open;
