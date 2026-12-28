//! Chat demo: a Vite + React frontend (with a Rust/WASM Muxio
//! client) built **inside Docker** at compile time and embedded
//! into this binary by `docker_embed!`, talking Muxio RPC over a
//! WebSocket to the Rust service in the same binary.
//!
//! Two modes, selected by the build profile alone:
//!
//! - Release (`cargo run --release`): `docker_embed!` builds the
//!   frontend in Docker while `rustc` expands the macro and
//!   generates `SiteAssets` with the staged files baked in via
//!   `include_bytes!`. This binary serves that embedded app and
//!   answers `/rpc` itself.
//! - Debug (`cargo run`): nothing is embedded and Docker does not
//!   build at compile time. The binary builds and runs the Vite
//!   dev server in a Docker container directly (live
//!   `embedded-app/frontend` sources bind-mounted) and proxies its
//!   own port to it, HMR WebSocket included, while still answering
//!   `/rpc` itself. Edits under `embedded-app/frontend/` hot-reload
//!   with no restart and no host Node.js, and the chat keeps
//!   working throughout: this is the loop for developing the
//!   frontend against the real Rust service.
//!
//! Caching (release): OxDock fingerprints the build context, so
//! editing anything under `embedded-app/` re-runs the Docker build
//! on the next `cargo build`, while an unchanged tree skips Docker
//! and reuses `container-artifacts/`.
//!
//! The frontend talks to a Muxio RPC service in this same binary:
//! a Rust/WASM client (built by the Dockerfile's WASM stage and
//! embedded alongside the page) opens a WebSocket to `/rpc`,
//! where the sync Muxio server (`muxio-sync-rpc-server`) dispatches
//! calls defined in `examples/chat/chat-service-definition`. It's a chat
//! room: messages sent in one browser are pushed to every other
//! connected browser via server-to-client Muxio RPC calls, live.
//!
//! HTTP serving is the service layer's job: release builds merge
//! `docker_embed_tiny_http_service::assets_router` with the `/rpc`
//! WebSocket route and serve the result via `serve_router` (the
//! vite-react example is the plain `serve` form of the same
//! thing). The `/rpc` handler delegates the WebSocket-to-sync-server
//! bridge, per-connection registration, and notifications to
//! `docker-embed-muxio-ws-service`; this binary keeps only the chat
//! state and handlers. In debug builds tiny-http-service's proxy
//! fallback forwards everything except `/rpc` to the Vite dev
//! server (managed by `docker-embed-vite-dev-service`) instead of
//! serving embedded assets.
//!
//! This file is only the entry point: the implementation lives in
//! the modules below (`app` wiring, `assets`, `cli`, `dev`,
//! `handlers`, `state`, `usernames`).

mod app;
mod assets;
mod cli;
mod dev;
mod handlers;
mod state;
mod usernames;

fn main() -> std::process::ExitCode {
    app::run()
}
