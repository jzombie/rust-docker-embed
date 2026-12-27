# docker-embed-chat-example

> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

A chat app in one Rust binary: a React frontend talks to the
Rust server in the same binary over a WebSocket. Open it in two
browser windows: messages (and typing notices) appear live in the
other one.

```sh
cargo run -p docker-embed-chat-example            # debug: live dev mode
cargo run -p docker-embed-chat-example --release  # release: embedded app
```

The binary opens your browser at http://127.0.0.1:3000
(`--no-open` turns that off). No other process to start.

## Debug vs release

The build profile picks the mode; there are no mode flags.

- **Debug** (`cargo run`): nothing is embedded. The binary
  starts the Vite dev server in a Docker container with your
  frontend sources mounted in, proxies to it (hot reload
  included), and still answers `/rpc` itself — so you can edit
  the frontend and see changes instantly, while the WASM client
  keeps talking to the local Rust service. No host Node.js.
- **Release** (`cargo run --release`): Docker builds everything
  at compile time (the Rust/WASM client, then the production
  frontend, type-check included) and embeds it in the binary.
  Runtime needs no Docker and no Node.

Edit-and-see-it rules of thumb: frontend edits need nothing but
a browser refresh in debug mode. Dependency changes
(`package.json`) need a restart. Rust changes (server, WASM
client, or the shared contract) need a restart in debug mode,
and a rebuild in release mode as usual.

## How the pieces fit

```
container/                  Docker build context
├── Dockerfile              builds the WASM client + frontend, exports the app
├── wasm-client/            Rust/WASM client for the browser (see its README)
└── frontend/               Vite + React + TypeScript app

chat-service-definition/    the shared RPC contract both sides compile against
src/                        the Rust binary: server, routes, CLI, chat state
```

- **Shared contract** ([`chat-service-definition/`](chat-service-definition/README.md)):
  both sides compile against one crate describing the methods
  (`SendChatMessage`, `GetRecentMessages`, typing notices,
  username generation), so client/server mismatches are compile
  errors.
- **Browser side**: the frontend's RPC glue pumps WebSocket
  bytes to the WASM client and surfaces server notifications to
  React. On (re)connect it fetches recent history; the UI
  de-duplicates by sequence number.
- **Binary side**: one axum app serves the embedded app (or the
  debug proxy) and the `/rpc` WebSocket on a single port, via
  [`docker-embed-tiny-http-service`](../../crates/services/embedded/tiny-http-service/README.md)
  and [`docker-embed-muxio-ws-service`](../../crates/services/embedded/muxio-ws-service/README.md).
  Explicit routes win over fallbacks, so `/rpc` stays local in
  both modes. Chat state (history, timestamps) lives in memory
  in `src/state.rs`; typing notices are relayed, never stored.
- **Debug dev server**: started and stopped by the binary via
  [`docker-embed-vite-dev-service`](../../crates/services/dev/vite-dev-service/README.md);
  Ctrl-C stops both the proxy and the container.

Options: `--host`, `--port` (default 3000), `--no-open`, `--list`
(what's embedded; release builds only), `--dev-port` (debug
only), `--help`.

## Prerequisites

Rust, and Docker running (release builds shell out to it at
compile time; debug mode builds/runs the dev container). First
builds need network access for base images and packages. No host
Node.js in either mode.

## Tests

```sh
cargo test -p docker-embed-chat-example                            # dev-mode unit tests
cargo test -p docker-embed-chat-example --release                  # + embedded-asset tests
cargo test -p docker-embed-chat-example-service-definition         # contract round-trips
```

Embedded-asset tests compile only in release builds, since debug
builds embed nothing by design.

## Publishing

This example publishes together with its companion crates (core
crate, services, contract crate, then this crate; the WASM
client stays inside Docker). Its `container-artifacts/` tree is
gitignored and
force-included in the package: generate it with
`cargo build --release`, then publish with
`cargo publish --allow-dirty --no-verify` so nothing builds at
publish time (see the [main README](../../README.md)). A fresh
clone regenerates the tree with Docker on first build.

## Troubleshooting

- **`docker not found` / daemon errors** — install Docker
  Desktop/Engine and start it.
- **Stale page after editing Rust WASM code** — restart the
  binary so the WASM client rebuilds.
- **Browser didn't open** — the URL is printed first; that's the
  address to visit.

## License

`docker-embed-chat-example` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
