//! Barebones `docker-embed` showcase: a default Vite + React app
//! built inside Docker at `cargo build` time, embedded into this
//! binary, and served by the tiny std-only server from
//! `docker-embed-tiny-http-service` crate (one thread per connection).
//!
//! Run it with `cargo run -p docker-embed-vite-react-example`, then
//! open the printed URL. The binary needs neither Docker nor Node.js
//! at runtime: everything it serves comes from the embedded snapshot.
//! `--list` prints the embedded files and exits.

use clap::Parser;
use docker_embed::docker_embed;
use docker_embed_tiny_http_service::{ServeConfig, print_assets, serve};

docker_embed! {
    name: Assets,
    context: "container",
    assert_contains: ("index.html", "<div id=\"root\">"),
}

// Adapt the generated accessor to the web server's trait surface.
docker_embed_tiny_http_service::impl_embedded_assets!(Assets);

#[derive(Parser)]
#[command(
    version,
    about = "Serve the embedded Vite + React app over HTTP (std-only server)"
)]
struct Args {
    /// Address to bind
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Port to listen on
    #[arg(long, default_value_t = 3000)]
    port: u16,

    /// List the embedded files and exit
    #[arg(long)]
    list: bool,
}

fn main() {
    let args = Args::parse();
    if args.list {
        print_assets::<Assets>();
        return;
    }

    let config = ServeConfig {
        host: args.host,
        port: args.port,
        // Keys are staged under `<context>/<dest>/…`.
        prefix: "container/dist".to_string(),
    };
    if let Err(err) = serve::<Assets>(&config) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
