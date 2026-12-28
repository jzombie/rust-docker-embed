#![doc = include_str!("../README.md")]
//! Non-core dependency base for `docker-embed`, kept out of the core
//! crate so the embedding macro stays dependency-light. This crate
//! holds no service logic of its own: it re-exports every
//! third-party crate the service crates (and consuming binaries)
//! use, each behind the opt-in feature that pulls it in
//! (`tiny-http`: `axum`, `tokio`, `mime_guess`, `percent-encoding`;
//! `proxy`: `reqwest`, `tokio-tungstenite`, `futures-util`;
//! `muxio-ws`: `axum`, `tokio`, `futures-util`, `futures-executor`,
//! and the Muxio crates; `muxio-rpc-service`/`muxio-wasm`: the
//! Muxio crates the shared contract and WASM client use, plus
//! `bitcode` (contract serialization) and `js-sys`/`wasm-bindgen`/
//! `wasm-bindgen-futures` (WASM client);
//! `vite-dev`: `oxdock`;
//! `cli`/`chrono`/`open`: `clap`/`chrono`/
//! `open`; `python`: `flate2`/`tar`/`line-ending`;
//! `test-util`: `tempfile`). The
//! service crates depend on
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

#[cfg(any(feature = "muxio-ws", feature = "muxio-wasm"))]
pub use muxio_rpc_service_endpoint;

#[cfg(feature = "muxio-ws")]
pub use muxio_rpc_service_caller;

#[cfg(feature = "muxio-ws")]
pub use muxio_sync_rpc_server;

#[cfg(feature = "muxio-rpc-service")]
pub use muxio_rpc_service;

#[cfg(feature = "muxio-wasm")]
pub use muxio_wasm_rpc_client;

#[cfg(feature = "muxio-rpc-service")]
pub use bitcode;

#[cfg(feature = "muxio-wasm")]
pub use js_sys;

#[cfg(feature = "muxio-wasm")]
pub use wasm_bindgen;

#[cfg(feature = "muxio-wasm")]
pub use wasm_bindgen_futures;

#[cfg(feature = "vite-dev")]
pub use oxdock;

#[cfg(feature = "cli")]
pub use clap;

#[cfg(feature = "chrono")]
pub use chrono;

#[cfg(feature = "open")]
pub use open;

#[cfg(feature = "python")]
pub use flate2;

#[cfg(feature = "python")]
pub use tar;

#[cfg(feature = "python")]
pub use line_ending;

#[cfg(feature = "test-util")]
pub use tempfile;

#[cfg(feature = "test-util")]
pub use toml_edit;
