use clap::Parser;
use docker_embed::endpoints::EndpointArgs;
use docker_embed_extras::clap;

pub(crate) const DEFAULT_HOST: &str = "127.0.0.1";
pub(crate) const DEFAULT_PORT: u16 = 3000;

#[derive(Clone, Parser)]
#[command(
    // name/version/about are recycled from Cargo.toml by clap_derive
    // (CARGO_PKG_NAME / CARGO_PKG_VERSION / CARGO_PKG_DESCRIPTION);
    // only the prose Cargo doesn't know about is spelled out here.
    version,
    about,
    long_about = "Build a Vite + React + TypeScript app inside Docker at compile time, \
embed it into this binary with docker-embed, and serve it from a tiny built-in \
web server that also answers Muxio RPC at /rpc.",
    after_long_help = "A release build (`cargo run --release`) embeds the built app and \
serves it. A debug build (`cargo run`) embeds nothing: it starts the Vite dev \
server in Docker and proxies to it (HMR included) while still answering /rpc, \
so frontend edits live-reload against this Rust service."
)]
pub struct Opts {
    /// Runner endpoint flags (`-p`/`--listen`), the shared
    /// interface every serving binary presents; with none,
    /// binds DEFAULT_HOST:DEFAULT_PORT.
    #[command(flatten)]
    pub endpoints: EndpointArgs,

    /// Do not open a web browser (the URL is still printed)
    #[arg(long = "no-open", conflicts_with = "open")]
    pub no_open: bool,

    /// Open a web browser at the app by default
    #[arg(long)]
    pub open: bool,

    /// List the embedded files and exit
    #[arg(long)]
    pub list: bool,
}
