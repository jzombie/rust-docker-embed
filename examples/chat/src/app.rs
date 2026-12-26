use docker_embed_extras::axum::{Router, routing::get};
use docker_embed_extras::clap;
use docker_embed_extras::open;
use clap::Parser;

use crate::{
    assets,
    cli::Opts,
    dev,
    handlers::{RPC_PATH, rpc_websocket},
};

/// Dev mode is simply a non-release build: `cargo run` serves the
/// Vite dev server through this binary's proxy, `cargo run
/// --release` serves the embedded production app. Either way
/// `/rpc` is answered here, so the frontend talks to this Rust
/// service in both modes.
const DEV: bool = cfg!(debug_assertions);

pub fn run() -> std::process::ExitCode {
    let mut opts = Opts::parse();
    if opts.open {
        opts.no_open = false;
    }

    if opts.list {
        assets::print_embedded_files();
        return std::process::ExitCode::SUCCESS;
    }

    // Dev mode: bring the Dockerized Vite dev server up before we
    // advertise the URL. It lives until `run` returns (its Drop
    // removes the container); Ctrl-C goes to the whole foreground
    // process group, container included.
    let _dev_server = match dev::start_dev_server(&opts) {
        Ok(server) => server,
        Err(message) => {
            eprintln!("error: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let url = format!("http://{}:{}", opts.host, opts.port);
    if DEV {
        println!(
            "Dev mode: proxying {url} to the Vite dev server at \
             127.0.0.1:{} (live reload on)",
            opts.dev_port
        );
        println!("Edit files under container/frontend/ and watch the browser update.");
    } else {
        println!("Serving the embedded Vite app at {url}");
    }
    println!("Press Ctrl-C to stop.");

    if !opts.no_open
        && let Err(err) = open::that(&url)
    {
        eprintln!("warning: could not open a browser ({err}); visit {url}");
    }

    match docker_embed_tiny_http_service::serve_router(&opts.host, opts.port, app_router(&opts)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Compose the axum app for this build profile: the `/rpc`
/// WebSocket route always, plus either the service layer's asset
/// router (release) or the Vite proxy fallback (debug). Explicit
/// routes win over fallbacks in axum, so `/rpc` is never proxied
/// or asset-served.
#[allow(unused_variables)] // release branch ignores opts
fn app_router(opts: &Opts) -> Router {
    let app = Router::new().route(RPC_PATH, get(rpc_websocket));

    #[cfg(not(debug_assertions))]
    {
        app.merge(docker_embed_tiny_http_service::assets_router::<
            assets::SiteAssets,
        >("dist"))
    }
    #[cfg(debug_assertions)]
    {
        app.merge(docker_embed_tiny_http_service::proxy_router(
            "127.0.0.1",
            opts.dev_port,
        ))
    }
}
