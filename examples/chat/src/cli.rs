use clap::Parser;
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
    /// Address to bind
    #[arg(long, default_value_t = DEFAULT_HOST.to_string())]
    pub host: String,

    /// Port to listen on
    #[arg(long, default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// Do not open a web browser (the URL is still printed)
    #[arg(long = "no-open", conflicts_with = "open")]
    pub no_open: bool,

    /// Open a web browser at the app by default
    #[arg(long)]
    pub open: bool,

    /// List the embedded files and exit
    #[arg(long)]
    pub list: bool,

    /// Host port for the Vite dev server (debug builds only)
    #[arg(long = "dev-port", value_name = "PORT", default_value_t = docker_embed_vite_dev_service::DEFAULT_DEV_PORT)]
    pub dev_port: u16,
}
