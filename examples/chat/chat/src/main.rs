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
//!   build at compile time. The binary starts the Vite dev server
//!   in Docker (`container/docker-compose.dev.yml`, live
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
//! thing). The `/rpc` handler bridges axum's async WebSocket to
//! the sync Muxio server over channels (see `bridge`); in debug
//! builds a proxy fallback forwards everything except `/rpc` to
//! the Vite dev server instead of serving embedded assets.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use axum::{
    Router,
    extract::{WebSocketUpgrade, ws::WebSocket},
    response::IntoResponse,
    routing::get,
};
use clap::Parser;
use futures_executor::block_on as futures_block_on;
use futures_util::{SinkExt, StreamExt};

use docker_embed_chat_example_service_definition::{
    ChatMessage, ChatMessageNotification, GenerateUsername, GetRecentMessages,
    RpcMethodPrebuffered, SendChatMessage, SetTyping, TypingChanged,
};
use muxio_rpc_service_caller::prebuffered::RpcCallPrebuffered;
use muxio_rpc_service_endpoint::RpcServiceEndpointInterface;
use muxio_sync_rpc_server::RpcSyncServer;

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

#[cfg(debug_assertions)]
#[allow(dead_code)]
fn dev_build_references_facade() {
    // Referenced so the `docker-embed` dependency counts as used in
    // debug builds, where the macro invocation above is cfg'd out.
    let _ = docker_embed::watch::<&std::path::Path>;
}

#[cfg(not(debug_assertions))]
#[allow(dead_code)]
fn release_build_references_dev_proxy_crates() {
    // Referenced so reqwest/tokio-tungstenite count as used in
    // release builds, where the dev proxy code is cfg'd out.
    let _ = std::any::type_name::<reqwest::Client>();
    let _ = std::any::type_name::<tokio_tungstenite::tungstenite::Message>();
}

#[cfg(not(debug_assertions))]
#[allow(dead_code)] // used by the release-only embedded-asset tests
const INDEX_KEY: &str = "dist/index.html";
const RPC_PATH: &str = "/rpc";
const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 3000;
const DEFAULT_DEV_PORT: u16 = 5173;
const DEV_COMPOSE_PROJECT: &str = concat!(env!("CARGO_PKG_NAME"), "-dev");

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
    // advertise the URL. The stack lives until main returns (its
    // Drop runs `docker compose down`); Ctrl-C goes to the whole
    // foreground process group, compose included.
    let _dev_stack = if DEV {
        match DevStack::start(&opts, opts.port) {
            Ok(stack) => Some(stack),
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
        app.fallback(proxy_fallback)
            .with_state(Arc::new(ProxyState {
                dev_port: opts.dev_port,
                client: reqwest::Client::new(),
            }))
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
         is proxied instead (see container/docker-compose.dev.yml)"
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
    #[arg(long = "dev-port", value_name = "PORT", default_value_t = DEFAULT_DEV_PORT)]
    dev_port: u16,

    /// Compose file for debug-build dev mode [default: container/docker-compose.dev.yml in this repo]
    #[arg(long = "dev-compose", value_name = "PATH")]
    dev_compose_file: Option<PathBuf>,
}

/// Handle one Muxio RPC connection: upgrade the WebSocket, then
/// bridge it to a sync Muxio server running on a blocking thread.
async fn rpc_websocket(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(|socket| async move {
        bridge(socket).await;
    })
}

/// Pump binary WebSocket messages into the sync server's reader
/// half and its writer half's chunks back out as binary messages.
/// Dropping either direction's sender ends that half (EOF for the
/// reader), which is how a socket close terminates the sync
/// server.
async fn bridge(socket: WebSocket) {
    use tokio::sync::mpsc::unbounded_channel;

    let (to_sync_tx, to_sync_rx) = unbounded_channel::<Vec<u8>>();
    let (to_ws_tx, to_ws_rx) = unbounded_channel::<Vec<u8>>();

    let (mut ws_tx, mut ws_rx) = socket.split();
    let pump_in = tokio::spawn(async move {
        while let Some(Ok(message)) = ws_rx.next().await {
            match message {
                axum::extract::ws::Message::Binary(bytes) => {
                    if to_sync_tx.send(bytes.to_vec()).is_err() {
                        break;
                    }
                }
                axum::extract::ws::Message::Text(text) => {
                    if to_sync_tx.send(text.as_bytes().to_vec()).is_err() {
                        break;
                    }
                }
                axum::extract::ws::Message::Close(_) => break,
                // Pings are answered by axum's WebSocket; nothing to relay.
                axum::extract::ws::Message::Ping(_) | axum::extract::ws::Message::Pong(_) => {}
            }
        }
        // Dropping to_sync_tx signals EOF to the sync reader.
    });
    let pump_out = tokio::spawn(async move {
        let mut to_ws_rx = to_ws_rx;
        while let Some(chunk) = to_ws_rx.recv().await {
            if ws_tx
                .send(axum::extract::ws::Message::Binary(chunk.into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    // The sync server blocks on reads/writes, so it runs on a
    // blocking thread where the channel ends use their blocking
    // operations.
    let _ = tokio::task::spawn_blocking(move || {
        run_sync_server(
            Box::new(ChannelReader::new(to_sync_rx)),
            Box::new(ChannelWriter(to_ws_tx)),
        );
    })
    .await;

    let _ = pump_in.await;
    let _ = pump_out.await;
}

/// Read half for the sync Muxio server: each channel item is one
/// WebSocket binary message; an empty channel is EOF.
struct ChannelReader {
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    fn new(rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) -> Self {
        ChannelReader {
            rx,
            pending: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.pending.len() {
            match self.rx.blocking_recv() {
                Some(chunk) => {
                    self.pending = chunk;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let n = (self.pending.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Write half for the sync Muxio server: every emit chunk becomes
/// one channel item, pumped out as one binary WebSocket frame.
struct ChannelWriter(tokio::sync::mpsc::UnboundedSender<Vec<u8>>);

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Unbounded sends never block, so the sync writer can use
        // the plain synchronous send from its blocking thread.
        self.0
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ws pump closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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

/// Every live connection's server handle, for server-to-client
/// notification calls. Weak refs: entries die with their
/// connection and are pruned on the next broadcast/disconnect.
/// The sync server implements the caller interface, so the
/// binary can call `ChatMessageNotification` on any of these.
static CONNECTIONS: Mutex<Vec<Weak<RpcSyncServer>>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Push a notification to every connected client except the sender
/// (identified by its self-slot, filled in after its server
/// starts). Excluding the sender matters: this runs inside the
/// sender's request handler, on its reader thread: a
/// notification call to itself would wait for a response that
/// only that same thread could read. The sender instead learns
/// its message from the RPC response (see the WASM client).
///
/// Async (awaited from the handler) rather than block_on: the
/// handler already runs inside the sync server's block_on, and
/// futures-executor panics on nested block_on. Awaiting here is
/// safe because each notification's response is driven by that
/// client's own reader thread, not this one.
async fn notify_others<M>(
    label: &str,
    input: M::Input,
    exclude: &Mutex<Option<Weak<RpcSyncServer>>>,
) where
    M: RpcCallPrebuffered,
    M::Input: Clone,
{
    let own = lock(exclude).clone();
    let clients: Vec<Arc<RpcSyncServer>> = lock(&CONNECTIONS)
        .iter()
        .filter_map(|weak| weak.upgrade())
        .filter(|client| {
            !own.as_ref()
                .is_some_and(|own| own.ptr_eq(&Arc::downgrade(client)))
        })
        .collect();
    eprintln!("muxio: notifying {} client(s) of {label}", clients.len());
    for client in &clients {
        if let Err(err) = M::call(&**client, input.clone()).await {
            eprintln!("warning: {label} notification to a client failed: {err:?}");
        }
    }
}

/// Run one Muxio sync server over the bridged byte halves until
/// the reader reaches EOF (socket closed). Blocks the calling
/// (blocking-pool) thread for the life of the connection.
fn run_sync_server(read: Box<dyn Read + Send>, write: Box<dyn Write + Send>) {
    let setup = RpcSyncServer::setup(read, write);
    let endpoint = setup.endpoint();
    // Filled in with this connection's own server handle once it
    // starts, so notifications can exclude the sender.
    let self_handle: Arc<Mutex<Option<Weak<RpcSyncServer>>>> = Arc::new(Mutex::new(None));

    if let Err(err) = futures_block_on(endpoint.register_prebuffered(SendChatMessage::METHOD_ID, {
        let self_handle = Arc::clone(&self_handle);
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
                notify_others::<ChatMessageNotification>(
                    "chat message",
                    message.clone(),
                    &self_handle,
                )
                .await;
                SendChatMessage::encode_response(message)
                    .map_err(|err| -> BoxError { Box::new(err) })
            }
        }
    })) {
        eprintln!("warning: could not register Muxio handler: {err}");
        return;
    }

    if let Err(err) = futures_block_on(endpoint.register_prebuffered(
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
    )) {
        eprintln!("warning: could not register Muxio history handler: {err}");
        return;
    }

    // Typing presence is a stateless relay: forward each notice
    // to everyone else as a TypingChanged call. Receivers expire
    // notices locally (rpc.ts), so no server-side typing state
    // can go stale when a tab closes mid-type.
    if let Err(err) = futures_block_on(endpoint.register_prebuffered(SetTyping::METHOD_ID, {
        let self_handle = Arc::clone(&self_handle);
        move |request_bytes, _ctx| {
            let self_handle = Arc::clone(&self_handle);
            async move {
                type BoxError = Box<dyn std::error::Error + Send + Sync>;
                let notice = SetTyping::decode_request(&request_bytes)
                    .map_err(|err| -> BoxError { Box::new(err) })?;
                notify_others::<TypingChanged>("typing notice", notice, &self_handle).await;
                SetTyping::encode_response(true).map_err(|err| -> BoxError { Box::new(err) })
            }
        }
    })) {
        eprintln!("warning: could not register Muxio typing handler: {err}");
        return;
    }

    // Username generation service: a tab with no saved author
    // name asks for one; the per-process counter in
    // generate_username() keeps names unique while we run.
    if let Err(err) = futures_block_on(endpoint.register_prebuffered(
        GenerateUsername::METHOD_ID,
        |request_bytes, _ctx| async move {
            type BoxError = Box<dyn std::error::Error + Send + Sync>;
            GenerateUsername::decode_request(&request_bytes)
                .map_err(|err| -> BoxError { Box::new(err) })?;
            GenerateUsername::encode_response(generate_username())
                .map_err(|err| -> BoxError { Box::new(err) })
        },
    )) {
        eprintln!("warning: could not register Muxio username handler: {err}");
        return;
    }

    let server = setup.start();
    {
        let weak = Arc::downgrade(&server);
        *lock(&self_handle) = Some(weak.clone());
        lock(&CONNECTIONS).push(weak);
    }
    server.join_reader();
    drop(server);
    lock(&CONNECTIONS).retain(|weak| weak.upgrade().is_some());
}

/// State for the debug-build proxy fallback.
#[cfg(debug_assertions)]
struct ProxyState {
    dev_port: u16,
    client: reqwest::Client,
}

/// Debug-build fallback: forward everything to the Vite dev
/// server. Plain requests go through reqwest (streamed back);
/// WebSocket upgrades (HMR) are relayed message-by-message
/// between the browser socket and an upstream socket to Vite, so
/// the browser's HMR client reconnects through this port.
#[cfg(debug_assertions)]
async fn proxy_fallback(
    axum::extract::State(state): axum::extract::State<Arc<ProxyState>>,
    req: axum::extract::Request,
) -> axum::response::Response {
    use axum::extract::FromRequestParts;
    use axum::http::{StatusCode, header};

    let (mut parts, body) = req.into_parts();
    if is_websocket_upgrade(&parts.headers) {
        let path_and_query = parts
            .uri
            .path_and_query()
            .map(|pq| pq.as_str().to_string())
            .unwrap_or_else(|| "/".to_string());
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(ws) => {
                let dev_port = state.dev_port;
                ws.on_upgrade(move |socket| async move {
                    relay_websocket(socket, dev_port, path_and_query).await;
                })
                .into_response()
            }
            Err(rejection) => rejection.into_response(),
        };
    }

    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let url = format!("http://127.0.0.1:{}{path_and_query}", state.dev_port);
    let mut builder = state.client.request(parts.method.clone(), &url);
    for (name, value) in parts.headers.iter() {
        // Hop-by-hop / framing headers are rebuilt by reqwest from
        // the actual request it sends.
        let n = name.as_str();
        if n == header::HOST.as_str()
            || n == header::CONNECTION.as_str()
            || n == header::CONTENT_LENGTH.as_str()
            || n == header::TRANSFER_ENCODING.as_str()
            || n == header::TE.as_str()
            || n == header::TRAILER.as_str()
            || n == header::UPGRADE.as_str()
            || n == "keep-alive"
            || n == "proxy-authorization"
            || n == "proxy-authenticate"
        {
            continue;
        }
        builder = builder.header(name.clone(), value.clone());
    }
    let bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("request body error: {err}\n"),
            )
                .into_response();
        }
    };
    match builder.body(bytes).send().await {
        Ok(resp) => {
            let status = resp.status();
            let mut response = axum::response::Response::builder().status(status);
            for (name, value) in resp.headers().iter() {
                let n = name.as_str();
                if n == header::CONNECTION.as_str()
                    || n == header::TRANSFER_ENCODING.as_str()
                    || n == header::CONTENT_LENGTH.as_str()
                {
                    continue;
                }
                response = response.header(name.clone(), value.clone());
            }
            match response.body(axum::body::Body::from_stream(resp.bytes_stream())) {
                Ok(response) => response,
                Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response(),
            }
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "Vite dev server is not reachable at 127.0.0.1:{} ({err})\n",
                state.dev_port
            ),
        )
            .into_response(),
    }
}

/// Relay an upgraded browser WebSocket to the Vite dev server's
/// WebSocket at the same path, message by message, until either
/// side closes.
#[cfg(debug_assertions)]
async fn relay_websocket(browser: WebSocket, dev_port: u16, path_and_query: String) {
    use tokio_tungstenite::tungstenite::Message as UpMessage;

    let url = format!("ws://127.0.0.1:{dev_port}{path_and_query}");
    let Ok((upstream, _response)) = tokio_tungstenite::connect_async(&url).await else {
        eprintln!("warning: dev proxy could not reach Vite WebSocket at {url}");
        return;
    };
    let (mut up_tx, mut up_rx) = upstream.split();
    let (mut down_tx, mut down_rx) = browser.split();

    let browser_to_vite = async {
        while let Some(Ok(message)) = down_rx.next().await {
            let up = match message {
                axum::extract::ws::Message::Text(text) => UpMessage::Text(text.to_string().into()),
                axum::extract::ws::Message::Binary(bytes) => UpMessage::Binary(bytes),
                axum::extract::ws::Message::Ping(bytes) => UpMessage::Ping(bytes),
                axum::extract::ws::Message::Pong(bytes) => UpMessage::Pong(bytes),
                axum::extract::ws::Message::Close(_) => {
                    let _ = up_tx.send(UpMessage::Close(None)).await;
                    break;
                }
            };
            if up_tx.send(up).await.is_err() {
                break;
            }
        }
    };
    let vite_to_browser = async {
        while let Some(Ok(message)) = up_rx.next().await {
            let down = match message {
                UpMessage::Text(text) => axum::extract::ws::Message::Text(text.to_string().into()),
                UpMessage::Binary(bytes) => axum::extract::ws::Message::Binary(bytes),
                UpMessage::Ping(bytes) => axum::extract::ws::Message::Ping(bytes),
                UpMessage::Pong(bytes) => axum::extract::ws::Message::Pong(bytes),
                UpMessage::Close(_) => {
                    let _ = down_tx.send(axum::extract::ws::Message::Close(None)).await;
                    break;
                }
                UpMessage::Frame(frame) => {
                    axum::extract::ws::Message::Binary(frame.into_payload().into())
                }
            };
            if down_tx.send(down).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = browser_to_vite => {}
        _ = vite_to_browser => {}
    }
}

#[cfg(debug_assertions)]
fn is_websocket_upgrade(headers: &axum::http::HeaderMap) -> bool {
    let has_token = |name: &str, token: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| {
                v.split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case(token))
            })
    };
    has_token(axum::http::header::CONNECTION.as_str(), "upgrade")
        && has_token(axum::http::header::UPGRADE.as_str(), "websocket")
}

/// Owns the foreground `docker compose up` child for the Vite dev
/// server. Startup polls the dev port until Vite accepts
/// connections (or the child exits / a generous deadline passes).
struct DevStack {
    child: Child,
    compose_file: PathBuf,
}

impl DevStack {
    fn start(opts: &Opts, public_port: u16) -> Result<Self, String> {
        let compose_file = opts.dev_compose_file.clone().unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("container/docker-compose.dev.yml")
        });
        if !compose_file.is_file() {
            return Err(format!(
                "dev compose file not found: {} (run from the repo \
                 checkout, or pass --dev-compose <PATH>)",
                compose_file.display()
            ));
        }
        if opts.dev_port == public_port {
            return Err(format!(
                "--dev-port {public_port} collides with the public port; \
                 pick a different --dev-port"
            ));
        }

        let mut child = Command::new("docker")
            .args(["compose", "-f"])
            .arg(&compose_file)
            .args(["-p", DEV_COMPOSE_PROJECT, "up", "--build"])
            .env("VITE_DEV_PORT", opts.dev_port.to_string())
            .env("VITE_HMR_CLIENT_PORT", public_port.to_string())
            .spawn()
            .map_err(|err| {
                format!(
                    "failed to start `docker compose` for dev mode \
                     (is Docker installed and running?): {err}"
                )
            })?;

        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|err| format!("waiting on `docker compose` failed: {err}"))?
            {
                return Err(format!(
                    "`docker compose up` exited early ({status}); \
                     see its output above"
                ));
            }
            if std::net::TcpStream::connect(("127.0.0.1", opts.dev_port)).is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "timed out waiting for the Vite dev server on port {}",
                    opts.dev_port
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
        }

        println!("Vite dev server is up; starting proxy on port {public_port}.");
        Ok(DevStack {
            child,
            compose_file,
        })
    }
}

impl Drop for DevStack {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["compose", "-f"])
            .arg(&self.compose_file)
            .args(["-p", DEV_COMPOSE_PROJECT, "down"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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

    #[test]
    fn channel_bridge_round_trips_bytes() {
        use tokio::sync::mpsc::unbounded_channel;

        let (tx, rx) = unbounded_channel::<Vec<u8>>();
        let writer = std::thread::spawn(move || {
            let mut w = ChannelWriter(tx);
            w.write_all(b"hello ").unwrap();
            w.write_all(b"muxio").unwrap();
        });
        let mut reader = ChannelReader::new(rx);
        let mut got = Vec::new();
        reader.read_to_end(&mut got).unwrap();
        writer.join().unwrap();
        assert_eq!(got, b"hello muxio");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn websocket_upgrade_detection() {
        use axum::http::{HeaderMap, header};

        let mut headers = HeaderMap::new();
        assert!(!is_websocket_upgrade(&headers));
        headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
        assert!(!is_websocket_upgrade(&headers));
        headers.insert(header::UPGRADE, "websocket".parse().unwrap());
        assert!(is_websocket_upgrade(&headers));
        headers.insert(header::CONNECTION, "keep-alive".parse().unwrap());
        assert!(!is_websocket_upgrade(&headers));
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
