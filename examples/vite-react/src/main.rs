//! Barebones `docker-embed` showcase: a Create React App-style
//! default React app (built with Vite) built inside Docker and
//! served by the `docker-embed-tiny-http-service` crate (axum
//! underneath).
//!
//! Two modes, selected by the build profile alone (the chat example
//! has its own `/rpc` route; the serving shape is the same):
//!
//! - Release (`cargo run --release`): `docker_embed!` builds the
//!   app in Docker at compile time and embeds it; this binary
//!   serves the embedded snapshot and needs neither Docker nor
//!   Node.js at runtime.
//! - Debug (`cargo run`): nothing is embedded and Docker does not
//!   build at compile time. The binary builds and runs the Vite
//!   dev server in a Docker container directly (live `embedded-app/`
//!   sources bind-mounted) via `docker-embed-vite-dev-service`,
//!   and proxies its own port to it, HMR included. Edits under
//!   `embedded-app/` hot-reload with no restart and no host Node.js.

use std::path::Path;

use clap::Parser;
#[cfg(not(debug_assertions))]
use docker_embed::docker_embed;
use docker_embed::endpoints::{EndpointArgs, ExposedEndpoint};
use docker_embed_extras::clap;
#[cfg(not(debug_assertions))]
use docker_embed_tiny_http_service::serve_on_all;
#[cfg(debug_assertions)]
use docker_embed_tiny_http_service::serve_router_on_all;

#[cfg(not(debug_assertions))]
docker_embed! {
    name: Assets,
    context: "embedded-app",
    out_dir: "container-artifacts",
    assert_contains: ("index.html", "<div id=\"root\">"),
}

/// Dev mode is simply a non-release build: `cargo run` proxies to
/// the Vite dev server in Docker, `cargo run --release` serves the
/// embedded production app.
const DEV: bool = cfg!(debug_assertions);

#[derive(Parser)]
#[command(
    version,
    about = "Serve the embedded Vite + React app over HTTP (debug builds proxy to the Vite dev server in Docker instead)"
)]
struct Args {
    /// Runner endpoint flags (`-p`/`--listen`), the shared
    /// interface every serving binary presents; with none,
    /// binds the default 127.0.0.1:3000 below.
    #[command(flatten)]
    endpoints: EndpointArgs,
}

/// Default public listen address when no `-p`/`--listen`
/// flag is given (the former `--host 127.0.0.1 --port 3000`).
fn default_listen() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([127, 0, 0, 1], 3000))
}

/// Logical endpoints this binary exposes: `web` always;
/// in debug builds also `dev`, which vite-dev-service
/// proxies straight to the Vite container (`-p
/// 5174:5173` reaches Vite without the Rust proxy).
fn exposed() -> Vec<ExposedEndpoint> {
    let mut exposed = vec![web_endpoint()];
    if DEV {
        exposed.push(ExposedEndpoint::named(
            docker_embed_vite_dev_service::DEFAULT_DEV_PORT,
            "dev",
        ));
    }
    exposed
}

fn web_endpoint() -> ExposedEndpoint {
    ExposedEndpoint::named(3000, "web")
}

fn main() {
    let args = Args::parse();

    // Runner binds the public sockets first (fail fast on
    // EADDRINUSE and on any inner this binary does not
    // expose); the server then serves on the claimed web
    // listeners instead of binding host/port itself. Every
    // publish to `web` serves; a `dev` publish (debug only)
    // is proxied to Vite by vite-dev-service below.
    let web = web_endpoint();
    let bound =
        match args
            .endpoints
            .bind_exposed_with_default_for(&exposed(), &web, default_listen())
        {
            Ok(bound) => bound,
            Err(err) => {
                eprintln!("error: failed to bind endpoint mapping: {err}");
                std::process::exit(1);
            }
        };
    let listeners = match bound.listeners_for(&web) {
        Ok(listeners) if !listeners.is_empty() => listeners,
        Ok(_) => {
            eprintln!("error: no web endpoint was bound");
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("error: failed to claim bound listener: {err}");
            std::process::exit(1);
        }
    };

    // Debug mode: bring the Dockerized Vite dev server up first.
    // It lives until main returns (its Drop removes the container);
    // Ctrl-C goes to the whole foreground process group.
    let _dev_server = if DEV {
        let config = docker_embed_vite_dev_service::ViteDevConfig::new(
            env!("CARGO_PKG_NAME"),
            Path::new(env!("CARGO_MANIFEST_DIR")),
            Path::new("embedded-app"),
            &bound,
            &web,
        );
        match docker_embed_vite_dev_service::start(&config) {
            Ok(server) => Some(server),
            Err(message) => {
                eprintln!("error: {message}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    let dev_port = _dev_server
        .as_ref()
        .map_or(0, docker_embed_vite_dev_service::ViteDevServer::dev_port);
    if let Err(err) = run(&args, listeners, dev_port) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

/// Release: serve the embedded assets (keys staged under
/// `<dest>/…`) on every web listener. Debug: proxy to the
/// Vite dev server in Docker on every web listener.
#[cfg(not(debug_assertions))]
fn run(_args: &Args, listeners: Vec<std::net::TcpListener>, _dev_port: u16) -> std::io::Result<()> {
    serve_on_all::<Assets>(listeners, "dist")
}

#[cfg(debug_assertions)]
fn run(_args: &Args, listeners: Vec<std::net::TcpListener>, dev_port: u16) -> std::io::Result<()> {
    serve_router_on_all(
        listeners,
        docker_embed_tiny_http_service::proxy_router("127.0.0.1", dev_port),
    )
}
