//! Barebones `docker-embed` showcase: a Create React App-style
//! default React app (built with Vite) built inside Docker at
//! `cargo build` time and embedded into this binary, served by the
//! `docker-embed-tiny-http-service` crate (axum underneath).
//!
//! Run it with `cargo run -p docker-embed-vite-react-example`, then
//! open the printed URL. The binary needs neither Docker nor Node.js
//! at runtime: everything it serves comes from the embedded snapshot.

use clap::Parser;
use docker_embed::docker_embed;
use docker_embed_tiny_http_service::serve;

docker_embed! {
    name: Assets,
    context: "container",
    assert_contains: ("index.html", "<div id=\"root\">"),
}

// Register Assets as the service's asset source. Expands to a
// plain `impl EmbeddedAssets for Assets` delegating to
// `Assets::get` — see the macro's docs in docker-embed-tiny-http-service.
docker_embed_tiny_http_service::register_assets!(Assets);

#[derive(Parser)]
#[command(version, about = "Serve the embedded Vite + React app over HTTP")]
struct Args {
    /// Address to bind
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Port to listen on
    #[arg(long, default_value_t = 3000)]
    port: u16,
}

fn main() {
    let args = Args::parse();

    // Keys are staged under `<dest>/…`.
    if let Err(err) = serve::<Assets>(&args.host, args.port, "dist") {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
