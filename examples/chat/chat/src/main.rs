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
//!   `container/frontend` sources bind-mounted) and proxies its
//!   own port to it, HMR WebSocket included, while still answering
//!   `/rpc` itself. Edits under `container/frontend/` hot-reload
//!   with no restart and no host Node.js, and the chat keeps
//!   working throughout: this is the loop for developing the
//!   frontend against the real Rust service.
//!
//! Caching (release): OxDock fingerprints the build context, so
//! editing anything under `container/` re-runs the Docker build
//! on the next `cargo build`, while an unchanged tree skips Docker
//! and reuses `prebuilt/`.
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

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use axum::{Router, extract::WebSocketUpgrade, response::IntoResponse, routing::get};
use clap::Parser;

use docker_embed_chat_example_service_definition::{
    ChatMessage, ChatMessageNotification, GenerateUsername, GetRecentMessages,
    RpcMethodPrebuffered, SendChatMessage, SetTyping, TypingChanged,
};
use docker_embed_muxio_ws_service::{MuxioWsService, SelfHandle};
use muxio_rpc_service_endpoint::RpcServiceEndpoint;

// Release builds embed the frontend: docker_embed! runs Docker at
// compile time (context "container", default dest "dist") and
// generates SiteAssets. Debug builds skip the macro entirely (no
// Docker build at compile time) and proxy to the Vite dev server
// instead; see DEV below.
#[cfg(not(debug_assertions))]
docker_embed::docker_embed! {
    name: SiteAssets,
    context: "container",
    // The sibling contract crate (../chat-service-definition)
    // sits outside the context; supply its parent directory as
    // the additional build context the WASM stage's
    // `COPY --from=rust` reads.
    docker_args: ["--build-context", "rust=.."],
    assert_contains: ("index.html", "<div id=\"root\">"),
}

// Register SiteAssets as the asset service's source (release only:
// debug builds have no embedded tree to serve).
#[cfg(not(debug_assertions))]
docker_embed_tiny_http_service::register_assets!(SiteAssets);

/// Dev mode is simply a non-release build: `cargo run` serves the
/// Vite dev server through this binary's proxy, `cargo run
/// --release` serves the embedded production app. Either way
/// `/rpc` is answered here, so the frontend talks to this Rust
/// service in both modes.
const DEV: bool = cfg!(debug_assertions);

#[allow(dead_code)] // used by the release-only embedded-asset tests
const INDEX_KEY: &str = "dist/index.html";
const RPC_PATH: &str = "/rpc";
const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 3000;

fn main() -> std::process::ExitCode {
    let mut opts = Opts::parse();
    if opts.open {
        opts.no_open = false;
    }

    if opts.list {
        print_embedded_files();
        return std::process::ExitCode::SUCCESS;
    }

    // Dev mode: bring the Dockerized Vite dev server up before we
    // advertise the URL. It lives until main returns (its Drop
    // removes the container); Ctrl-C goes to the whole foreground
    // process group, container included.
    let _dev_server = if DEV {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut config = docker_embed_vite_dev_service::ViteDevConfig::new(
            env!("CARGO_PKG_NAME"),
            manifest_dir,
            Path::new("container/frontend"),
            opts.port,
            opts.dev_port,
        );
        // The sibling contract crate sits outside the context; the
        // WASM stage reads it as the `rust` build context, resolved
        // relative to this manifest (the parent directory here).
        config.build_context = Some(("rust", Path::new("..")));
        // Generated WASM glue lives in the image at /wasm; copy it
        // into a tmpfs at src/wasm (the bind-mounted host tree has
        // no generated files, and tmpfs refreshes on every start).
        config.tmpfs = &["/app/src/wasm"];
        config.prepare = Some("cp -a /wasm/. /app/src/wasm/");
        match docker_embed_vite_dev_service::start(&config) {
            Ok(server) => Some(server),
            Err(message) => {
                eprintln!("error: {message}");
                return std::process::ExitCode::FAILURE;
            }
        }
    } else {
        None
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
        app.merge(docker_embed_tiny_http_service::assets_router::<SiteAssets>(
            "dist",
        ))
    }
    #[cfg(debug_assertions)]
    {
        app.merge(docker_embed_tiny_http_service::proxy_router(
            "127.0.0.1",
            opts.dev_port,
        ))
    }
}

#[cfg(not(debug_assertions))]
fn print_embedded_files() {
    let mut total = 0usize;
    for name in SiteAssets::iter() {
        let len = SiteAssets::get(&name).map(|f| f.data.len()).unwrap_or(0);
        total += len;
        println!("  {len:>9}  {name}");
    }
    println!("embedded: {total} bytes total");
}

#[cfg(debug_assertions)]
fn print_embedded_files() {
    println!(
        "dev (debug) build: nothing is embedded; the Vite dev server \
         in Docker is proxied instead"
    );
    println!("rebuild with --release to embed and list the production assets");
}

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
struct Opts {
    /// Address to bind
    #[arg(long, default_value_t = DEFAULT_HOST.to_string())]
    host: String,

    /// Port to listen on
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// Do not open a web browser (the URL is still printed)
    #[arg(long = "no-open", conflicts_with = "open")]
    no_open: bool,

    /// Open a web browser at the app [default]
    #[arg(long)]
    open: bool,

    /// List the embedded files and exit
    #[arg(long)]
    list: bool,

    /// Host port for the Vite dev server (debug builds only)
    #[arg(long = "dev-port", value_name = "PORT", default_value_t = docker_embed_vite_dev_service::DEFAULT_DEV_PORT)]
    dev_port: u16,
}

/// Handle one Muxio RPC connection: upgrade the WebSocket, then
/// bridge it to a sync Muxio server running on a blocking thread
/// (the bridge, channel adapters, and connection registry live in
/// `docker-embed-muxio-ws-service`).
async fn rpc_websocket(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(|socket| async move {
        muxio_service()
            .handle_socket(socket, register_chat_handlers)
            .await;
    })
}

/// The process-wide Muxio bridge service: one connection registry
/// shared by every `/rpc` socket, so handlers can notify all other
/// connected clients.
fn muxio_service() -> Arc<MuxioWsService> {
    static SERVICE: std::sync::OnceLock<Arc<MuxioWsService>> = std::sync::OnceLock::new();
    SERVICE
        .get_or_init(|| Arc::new(MuxioWsService::new()))
        .clone()
}

const MAX_STORED_MESSAGES: usize = 100;

/// Word lists for the username generator service. Kept in the
/// binary (not the frontend) so generated names come from one
/// place and stay unique per process via the counter below.
const USERNAME_ADJECTIVES: &[&str] = &[
    "brave", "calm", "clever", "cozy", "curious", "daring", "eager", "gentle", "happy", "jolly",
    "kind", "lively", "lucky", "merry", "noble", "proud", "quick", "quiet", "silly", "swift",
    "tidy", "vivid", "witty", "zesty",
];
const USERNAME_NOUNS: &[&str] = &[
    "otter", "fox", "owl", "bear", "wolf", "lynx", "heron", "badger", "finch", "gecko", "harbor",
    "island", "juniper", "kestrel", "lagoon", "maple", "nectar", "onyx", "panda", "quartz",
    "raven", "saffron", "tundra", "walnut",
];

static USERNAME_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One generated username: `{adjective}-{noun}-{n}`, where `n` is
/// a per-process sequence number, so names never repeat while
/// this binary runs. Word choice is mixed with a small xorshift
/// PRNG seeded by the clock and the counter (std has no RNG, and
/// this only needs variety, not cryptographic quality).
fn username_from_parts(counter: u64, seed: u64) -> String {
    let mut x = seed | 1;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    let adjective = USERNAME_ADJECTIVES[(r % USERNAME_ADJECTIVES.len() as u64) as usize];
    let noun_index = ((r >> 32) % USERNAME_NOUNS.len() as u64) as usize;
    let noun = USERNAME_NOUNS[noun_index];
    format!("{adjective}-{noun}-{}", counter + 1)
}

fn generate_username() -> String {
    let counter = USERNAME_COUNTER.fetch_add(1, Ordering::SeqCst);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    username_from_parts(counter, seed)
}

/// Chat state for the whole process, shared by every connected
/// frontend (each WebSocket gets its own sync server/endpoint,
/// but all handlers operate on this one history).
struct ChatState {
    messages: VecDeque<ChatMessage>,
    next_seq: u32,
}

static CHAT: Mutex<ChatState> = Mutex::new(ChatState {
    messages: VecDeque::new(),
    next_seq: 1,
});

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Register the chat handlers on one connection's endpoint. The
/// bridge service calls this before the sync server starts
/// routing; handlers keep only chat state here and delegate
/// notifications to the service.
fn register_chat_handlers(
    endpoint: &Arc<RpcServiceEndpoint<()>>,
    self_handle: &SelfHandle,
) -> Result<(), String> {
    docker_embed_muxio_ws_service::register(endpoint, SendChatMessage::METHOD_ID, {
        let self_handle = Arc::clone(self_handle);
        move |request_bytes, _ctx| {
            let self_handle = Arc::clone(&self_handle);
            async move {
                type BoxError = Box<dyn std::error::Error + Send + Sync>;
                let (author, text) = SendChatMessage::decode_request(&request_bytes)
                    .map_err(|err| -> BoxError { Box::new(err) })?;
                let message = {
                    let mut state = lock(&CHAT);
                    let seq = state.next_seq;
                    state.next_seq = state.next_seq.wrapping_add(1);
                    // Stamp the instant *and* the server's UTC
                    // offset, so clients can all render the same
                    // server-local wall-clock time instead of
                    // each converting into its own timezone.
                    let now = chrono::Local::now();
                    let sent_at_ms = now.timestamp_millis();
                    let server_utc_offset_minutes = now.offset().local_minus_utc() / 60;
                    let message = ChatMessage {
                        seq,
                        author,
                        text,
                        sent_at_ms,
                        server_utc_offset_minutes,
                    };
                    state.messages.push_back(message.clone());
                    while state.messages.len() > MAX_STORED_MESSAGES {
                        state.messages.pop_front();
                    }
                    message
                };
                muxio_service()
                    .notify_others::<ChatMessageNotification>(
                        "chat message",
                        message.clone(),
                        &self_handle,
                    )
                    .await;
                SendChatMessage::encode_response(message)
                    .map_err(|err| -> BoxError { Box::new(err) })
            }
        }
    })
    .map_err(|err| format!("could not register Muxio handler: {err}"))?;

    docker_embed_muxio_ws_service::register(
        endpoint,
        GetRecentMessages::METHOD_ID,
        |request_bytes, _ctx| async move {
            type BoxError = Box<dyn std::error::Error + Send + Sync>;
            let limit = GetRecentMessages::decode_request(&request_bytes)
                .map_err(|err| -> BoxError { Box::new(err) })?;
            let recent = {
                let state = lock(&CHAT);
                let skip = state.messages.len().saturating_sub(limit as usize);
                state.messages.iter().skip(skip).cloned().collect()
            };
            GetRecentMessages::encode_response(recent).map_err(|err| -> BoxError { Box::new(err) })
        },
    )
    .map_err(|err| format!("could not register Muxio history handler: {err}"))?;

    // Typing presence is a stateless relay: forward each notice
    // to everyone else as a TypingChanged call. Receivers expire
    // notices locally (rpc.ts), so no server-side typing state
    // can go stale when a tab closes mid-type.
    docker_embed_muxio_ws_service::register(endpoint, SetTyping::METHOD_ID, {
        let self_handle = Arc::clone(self_handle);
        move |request_bytes, _ctx| {
            let self_handle = Arc::clone(&self_handle);
            async move {
                type BoxError = Box<dyn std::error::Error + Send + Sync>;
                let notice = SetTyping::decode_request(&request_bytes)
                    .map_err(|err| -> BoxError { Box::new(err) })?;
                muxio_service()
                    .notify_others::<TypingChanged>("typing notice", notice, &self_handle)
                    .await;
                SetTyping::encode_response(true).map_err(|err| -> BoxError { Box::new(err) })
            }
        }
    })
    .map_err(|err| format!("could not register Muxio typing handler: {err}"))?;

    // Username generation service: a tab with no saved author
    // name asks for one; the per-process counter in
    // generate_username() keeps names unique while we run.
    docker_embed_muxio_ws_service::register(
        endpoint,
        GenerateUsername::METHOD_ID,
        |request_bytes, _ctx| async move {
            type BoxError = Box<dyn std::error::Error + Send + Sync>;
            GenerateUsername::decode_request(&request_bytes)
                .map_err(|err| -> BoxError { Box::new(err) })?;
            GenerateUsername::encode_response(generate_username())
                .map_err(|err| -> BoxError { Box::new(err) })
        },
    )
    .map_err(|err| format!("could not register Muxio username handler: {err}"))?;

    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_usernames_are_unique_and_well_formed() {
        use std::collections::HashSet;

        let mut seen = HashSet::new();
        for counter in 0..500u64 {
            let name = username_from_parts(counter, 0x1234_5678_9abc_def0 ^ counter);
            assert!(seen.insert(name.clone()), "duplicate username: {name}");
            let mut parts = name.split('-');
            let adjective = parts.next().expect("adjective");
            let noun_index: &str = parts.next().expect("noun");
            let suffix: u64 = parts
                .next()
                .expect("counter")
                .parse()
                .expect("numeric suffix");
            assert!(!adjective.is_empty() && !noun_index.is_empty());
            assert_eq!(suffix, counter + 1);
            assert!(parts.next().is_none(), "unexpected extra segment in {name}");
        }
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn index_html_is_embedded() {
        let index = SiteAssets::get(INDEX_KEY).expect("dist/index.html must be embedded");
        let html = String::from_utf8_lossy(&index.data);
        assert!(
            html.contains("<div id=\"root\">"),
            "index.html should contain the React mount point"
        );
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn every_asset_referenced_by_index_is_embedded() {
        let index = SiteAssets::get(INDEX_KEY).expect("index.html must be embedded");
        let html = String::from_utf8_lossy(&index.data);
        // Vite emits src="./assets/index-<hash>.js" style references
        // (relative base, see container/frontend/vite.config.ts).
        let mut checked = 0;
        for reference in html.match_indices("./") {
            let rest = &html[reference.0 + 2..];
            let end = rest.find('"').expect("closing quote after reference");
            let referenced = &rest[..end];
            if referenced.is_empty() {
                continue;
            }
            let key = format!("dist/{referenced}");
            assert!(
                SiteAssets::get(&key).is_some(),
                "index.html references {referenced}, but {key} is not embedded"
            );
            checked += 1;
        }
        assert!(checked > 0, "expected at least one asset reference");
    }
}
