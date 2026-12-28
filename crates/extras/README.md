# docker-embed-extras

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The shared toolbox of third-party crates for the
[docker-embed service crates](../../crates/services/): axum, tokio, the
Muxio crates, clap, and friends, each behind an opt-in feature.

**You usually don't add this crate yourself.** The service crates
(`docker-embed-tiny-http-service`, `docker-embed-vite-dev-service`,
and friends) depend on it for you, and it exists so every version
pin for those libraries lives in exactly one place
([`Cargo.toml`](Cargo.toml)) instead of being copied into each
service. If you fork or extend a service, this is the crate you
edit to bump a dependency.

## Features

Nothing is enabled by default. Turn on only what you use:

| Feature | Brings in | Used by |
|---|---|---|
| `tiny-http` | axum, tokio, mime_guess, percent-encoding | tiny-http-service |
| `proxy` | `tiny-http` + reqwest, tokio-tungstenite, futures-util | tiny-http-service (dev proxy) |
| `vite-dev` | oxdock | vite-dev-service |
| `muxio-ws` | axum, tokio, the Muxio server crates | muxio-ws-service |
| `muxio-rpc-service` | muxio-rpc-service, bitcode | shared RPC contracts |
| `muxio-wasm` | `muxio-rpc-service` + the WASM client crates | browser-side Muxio clients |
| `python` | tar, flate2, line-ending | python-interpreter-service |
| `cli` | clap | example binaries' `--help` handling |
| `chrono` | chrono | example binaries |
| `open` | open | chat example (opens your browser) |

Enabled crates are re-exported as `docker_embed_extras::axum`,
`docker_embed_extras::tokio`, and so on, so service code writes
`use docker_embed_extras::axum;` and never declares the real
dependency itself.

The core `docker-embed` crate does not depend on this crate at
all: embedding stays free of axum/tokio/clap weight unless you
opt into a service that needs them.

## License

`docker-embed-extras` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
