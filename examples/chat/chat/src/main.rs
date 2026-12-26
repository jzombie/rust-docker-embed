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
//! thing). The `/rpc` handler bridges axum's async WebSocket to
//! the sync Muxio server over channels (see `bridge`); in debug
//! builds the `docker-embed-vite-dev-service` proxy fallback
//! forwards everything except `/rpc` to the Vite dev server
//! instead of serving embedded assets.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};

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
        app.merge(docker_embed_vite_dev_service::router(opts.dev_port))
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
