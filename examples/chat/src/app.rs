use clap::Parser;
use docker_embed::endpoints::{ExposedEndpoint, browser_url};
use docker_embed_extras::axum::{Router, routing::get};
use docker_embed_extras::clap;
use docker_embed_extras::open;

use crate::{
    assets,
    cli::{DEFAULT_HOST, DEFAULT_PORT, Opts},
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

    // Runner binds the public sockets before anything is
    // advertised (fail fast on EADDRINUSE and on any inner
    // this binary does not expose); serving then happens on
    // the claimed web listeners, not a re-bind. Every
    // publish to `web` serves; a `dev` publish (debug only)
    // is proxied to Vite by vite-dev-service.
    let default_listen: std::net::SocketAddr = format!("{DEFAULT_HOST}:{DEFAULT_PORT}")
        .parse()
        .expect("default listen address");
    let web = ExposedEndpoint::named(DEFAULT_PORT, "web");
    let mut exposed = vec![web.clone()];
    if DEV {
        exposed.push(ExposedEndpoint::named(
            docker_embed_vite_dev_service::DEFAULT_DEV_PORT,
            "dev",
        ));
    }
    let bound = match opts
        .endpoints
        .bind_exposed_with_default_for(&exposed, &web, default_listen)
    {
        Ok(bound) => bound,
        Err(err) => {
            eprintln!("error: failed to bind endpoint mapping: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let addr = match bound.addr_for(&web) {
        Some(addr) => addr,
        None => {
            eprintln!("error: no web endpoint was bound");
            return std::process::ExitCode::FAILURE;
        }
    };
    let listeners = match bound.listeners_for(&web) {
        Ok(listeners) => listeners,
        Err(err) => {
            eprintln!("error: failed to claim bound listener: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };

    // Dev mode: bring the Dockerized Vite dev server up before we
    // advertise the URL. It lives until `run` returns (its Drop
    // removes the container); Ctrl-C goes to the whole foreground
    // process group, container included.
    let _dev_server = match dev::start_dev_server(&bound, &web) {
        Ok(server) => server,
        Err(message) => {
            eprintln!("error: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let dev_port = _dev_server
        .as_ref()
        .map_or(0, docker_embed_vite_dev_service::ViteDevServer::dev_port);
    // Wildcard binds (0.0.0.0/[::]) are not routable in a
    // browser; normalize to loopback for display/opening.
    let url = browser_url(addr);
    if DEV {
        println!(
            "Dev mode: proxying {url} to the Vite dev server at \
             127.0.0.1:{dev_port} (live reload on)"
        );
        println!("Edit files under embedded-app/frontend/ and watch the browser update.");
    } else {
        println!("Serving the embedded Vite app at {url}");
    }
    println!("Press Ctrl-C to stop.");

    if !opts.no_open
        && let Err(err) = open::that(&url)
    {
        eprintln!("warning: could not open a browser ({err}); visit {url}");
    }

    match docker_embed_tiny_http_service::serve_router_on_all(
        listeners,
        app_router(&opts, dev_port),
    ) {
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
#[allow(unused_variables)] // release branch ignores both parameters
fn app_router(opts: &Opts, dev_port: u16) -> Router {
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
            dev_port,
        ))
    }
}
