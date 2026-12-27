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
//!   dev server in a Docker container directly (live `container/`
//!   sources bind-mounted) via `docker-embed-vite-dev-service`,
//!   and proxies its own port to it, HMR included. Edits under
//!   `container/` hot-reload with no restart and no host Node.js.

use std::path::Path;

use clap::Parser;
#[cfg(not(debug_assertions))]
use docker_embed::docker_embed;
use docker_embed_extras::clap;
#[cfg(not(debug_assertions))]
use docker_embed_tiny_http_service::serve;
#[cfg(debug_assertions)]
use docker_embed_tiny_http_service::serve_router;

#[cfg(not(debug_assertions))]
docker_embed! {
    name: Assets,
    context: "container",
    out_dir: "container-artifacts",
    assert_contains: ("index.html", "<div id=\"root\">"),
}

// Register Assets as the service's asset source (release only:
// debug builds have no embedded tree to serve). Expands to a plain
// `impl EmbeddedAssets for Assets` delegating to `Assets::get`; see
// the macro's docs in docker-embed-tiny-http-service.
#[cfg(not(debug_assertions))]
docker_embed_tiny_http_service::register_assets!(Assets);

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
    /// Address to bind
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Port to listen on
    #[arg(long, default_value_t = 3000)]
    port: u16,

    /// Host port for the Vite dev server (debug builds only)
    #[arg(long = "dev-port", value_name = "PORT", default_value_t = docker_embed_vite_dev_service::DEFAULT_DEV_PORT)]
    dev_port: u16,
}

fn main() {
    let args = Args::parse();

    // Debug mode: bring the Dockerized Vite dev server up first.
    // It lives until main returns (its Drop removes the container);
    // Ctrl-C goes to the whole foreground process group.
    let _dev_server = if DEV {
        let config = docker_embed_vite_dev_service::ViteDevConfig::new(
            env!("CARGO_PKG_NAME"),
            Path::new(env!("CARGO_MANIFEST_DIR")),
            Path::new("container"),
            args.port,
            args.dev_port,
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

    if let Err(err) = run(&args) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

/// Release: serve the embedded assets (keys staged under
/// `<dest>/…`). Debug: proxy to the Vite dev server in Docker.
#[cfg(not(debug_assertions))]
fn run(args: &Args) -> std::io::Result<()> {
    serve::<Assets>(&args.host, args.port, "dist")
}

#[cfg(debug_assertions)]
fn run(args: &Args) -> std::io::Result<()> {
    serve_router(
        &args.host,
        args.port,
        docker_embed_tiny_http_service::proxy_router("127.0.0.1", args.dev_port),
    )
}
