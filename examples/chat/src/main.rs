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
//! calls defined in `container/service-definition`. It's a chat
//! room: messages sent in one browser are pushed to every other
//! connected browser via server-to-client Muxio RPC calls, live.
//!
//! The server here is deliberately std-only (thread per
//! connection) because one listener must do three things at once:
//! serve or proxy HTTP, relay the dev HMR WebSocket, and terminate
//! the Muxio `/rpc` WebSocket. For plain embedded serving without
//! RPC or proxying, see the vite-react example, which uses
//! `docker-embed-tiny-http-service`.

use clap::Parser;
use std::path::PathBuf;

// Release builds embed the frontend: docker_embed! runs Docker at
// compile time (context "container", default dest "dist") and
// generates SiteAssets. Debug builds skip the macro entirely (no
// Docker build at compile time) and proxy to the Vite dev server
// instead; see DEV below.
#[cfg(not(debug_assertions))]
docker_embed::docker_embed! {
    name: SiteAssets,
    context: "container",
    assert_contains: ("index.html", "<div id=\"root\">"),
}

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
const INDEX_KEY: &str = "dist/index.html";
const RPC_PATH: &str = "/rpc";
const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 3000;
const DEFAULT_DEV_PORT: u16 = 5173;
#[allow(dead_code)] // only used by the `web` module
const DEV_COMPOSE_PROJECT: &str = concat!(env!("CARGO_PKG_NAME"), "-dev");

fn main() {
    let mut opts = Opts::parse();
    if opts.open {
        opts.no_open = false;
    }

    if opts.list {
        print_embedded_files();
        return;
    }

    if let Err(message) = web::serve(&opts) {
        eprintln!("error: {message}");
        std::process::exit(1);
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

/// Map a request path (already percent-decoded, starting with `/`) to
/// the embedded asset key, e.g. `/assets/index-abc.js` ->
/// `dist/assets/index-abc.js`. Returns `None` for traversal attempts.
#[cfg(not(debug_assertions))]
fn asset_key(path: &str) -> Option<String> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(INDEX_KEY.to_string());
    }
    if trimmed.split('/').any(|segment| segment == "..") {
        return None;
    }
    Some(format!("dist/{trimmed}"))
}

#[cfg(not(debug_assertions))]
fn mime_type(key: &str) -> &'static str {
    let ext = key.rsplit('.').next().unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "wasm" => "application/wasm",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "txt" => "text/plain; charset=utf-8",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    }
}

#[cfg(not(debug_assertions))]
fn has_extension(key: &str) -> bool {
    let last = key.rsplit('/').next().unwrap_or(key);
    last.contains('.')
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

    /// Port to listen on; bumps to the next free port if busy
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

/// Minimal std-only static file server for the embedded assets.
///
/// Deliberately dependency-free (one thread per connection is plenty
/// for a hello world): correct `Content-Type`/`Content-Length`,
/// `ETag`/`If-None-Match` from the SHA-256 OxDock stamps on each
/// asset, immutable caching for Vite's hashed `/assets/*` files,
/// `no-cache` for everything else, and an SPA fallback to
/// `index.html` for extensionless paths. Swap this module for axum or
/// actix-web when a real app outgrows it; nothing else changes,
/// because the assets come from `SiteAssets::get`.
///
/// In a debug build (`DEV`) the same listener instead
/// reverse-proxies to the Dockerized Vite dev server (started by
/// [`DevStack`]), forwarding the HMR WebSocket upgrade so edits
/// hot-reload at this URL rather than at Vite's own port.
///
/// One route is never proxied or served statically: `/rpc` upgrades
/// terminate here and become a Muxio RPC connection (see
/// `handle_rpc`). The frontend's Rust/WASM client speaks Muxio to
/// the service in this same binary; the sync Muxio server runs over
/// a small WebSocket-frame adapter (`WsReader`/`WsWriter`) so no
/// async runtime is involved on the native side.
mod web {
    use super::{DEV, DEV_COMPOSE_PROJECT, Opts, RPC_PATH};
    #[cfg(not(debug_assertions))]
    use super::{INDEX_KEY, SiteAssets, asset_key, has_extension, mime_type};
    use hello_service_definition::{
        ChatMessage, ChatMessageNotification, GenerateUsername, GetRecentMessages,
        RpcMethodPrebuffered, SendChatMessage, SetTyping, TypingChanged,
    };
    use muxio_rpc_service_caller::prebuffered::RpcCallPrebuffered;
    use muxio_rpc_service_endpoint::RpcServiceEndpointInterface;
    use muxio_sync_rpc_server::RpcSyncServer;
    use std::collections::VecDeque;
    use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::process::{Child, Command};
    use std::sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    };
    use std::time::{Duration, Instant};

    pub fn serve(opts: &Opts) -> Result<(), String> {
        // Try the requested port first, then bump upwards so a busy
        // port (e.g. a previous run still shutting down) is a notice
        // in the log instead of a dead end.
        let mut last_err = None;
        let mut listener = None;
        for port in opts.port..opts.port.saturating_add(20) {
            match TcpListener::bind((opts.host.as_str(), port)) {
                Ok(found) => {
                    if port != opts.port {
                        eprintln!("port {} is busy, serving on {} instead", opts.port, port);
                    }
                    listener = Some(found);
                    break;
                }
                Err(err) => last_err = Some(err),
            }
        }
        let listener = listener.ok_or_else(|| {
            format!(
                "could not bind {}:{} ({})",
                opts.host,
                opts.port,
                last_err.map(|e| e.to_string()).unwrap_or_default()
            )
        })?;

        let port = listener.local_addr().map(|a| a.port()).unwrap_or(opts.port);

        // Dev mode: bring the Dockerized Vite dev server up before we
        // advertise the URL. The stack lives until serve() returns;
        // Ctrl-C goes to the whole foreground process group, compose
        // included, and Drop runs `docker compose down` on any
        // graceful exit path. The public port is passed through so
        // Vite tells its HMR client to reconnect via this proxy.
        let _dev_stack = if DEV {
            if opts.dev_port == port {
                return Err(format!(
                    "--dev-port {port} collides with the public port; \
                     pick a different --dev-port"
                ));
            }
            Some(DevStack::start(opts, port)?)
        } else {
            None
        };

        let url = format!("http://{}:{}", opts.host, port);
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

        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let conn_opts = opts.clone();
                    std::thread::spawn(move || handle(stream, conn_opts));
                }
                Err(err) => eprintln!("warning: accept failed: {err}"),
            }
        }
        Ok(())
    }

    fn handle(mut stream: TcpStream, opts: Opts) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_nodelay(true);

        let Some((request, reader)) = read_request(&stream) else {
            return;
        };
        if request.upgrade && request.path == RPC_PATH {
            // Muxio RPC is served by this binary in both modes; in
            // dev mode it must not be proxied to Vite.
            handle_rpc(stream, reader, &request);
            return;
        }
        if DEV {
            if let Err(err) = proxy(&mut stream, reader, &request, &opts) {
                let (status, reason, message) = if request.chunked {
                    (
                        501,
                        "Not Implemented",
                        "chunked request bodies are not supported by the dev proxy\n".to_string(),
                    )
                } else {
                    (
                        502,
                        "Bad Gateway",
                        format!(
                            "Vite dev server is not reachable at \
                             127.0.0.1:{} ({err})\n",
                            opts.dev_port
                        ),
                    )
                };
                let _ = write_response(
                    &mut stream,
                    status,
                    reason,
                    "text/plain; charset=utf-8",
                    &[],
                    message.as_bytes(),
                    false,
                    None,
                );
            }
        } else {
            // Debug builds always take the proxy branch above; this
            // is the release-only embedded responder.
            #[cfg(not(debug_assertions))]
            let _ = respond(&mut stream, &request);
        }
    }

    pub(crate) struct Request {
        pub(crate) method: String,
        /// Raw request target, including any query string.
        pub(crate) target: String,
        /// Percent-decoded path, without the query string.
        pub(crate) path: String,
        pub(crate) headers: Vec<(String, String)>,
        pub(crate) content_length: usize,
        pub(crate) chunked: bool,
        pub(crate) upgrade: bool,
        #[allow(dead_code)] // read only by the release embedded responder
        pub(crate) if_none_match: Option<String>,
    }

    fn read_request(stream: &TcpStream) -> Option<(Request, BufReader<TcpStream>)> {
        // Own a clone of the socket handle so callers can also borrow
        // the original stream mutably (the dev proxy writes responses
        // to it while still reading the request body from `reader`).
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).ok()? == 0 {
            return None;
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();

        // Drain the headers (bounded), keeping them all: the embedded
        // server needs If-None-Match, the dev proxy needs to rebuild
        // the request for Vite.
        let mut headers: Vec<(String, String)> = Vec::new();
        for _ in 0..100 {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        headers.push((name.trim().to_string(), value.trim().to_string()));
                    }
                }
            }
        }

        let header = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        let raw_path = target.split('?').next().unwrap_or("/");
        Some((
            Request {
                method,
                path: percent_decode(raw_path),
                target,
                content_length: header("content-length")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0),
                chunked: header("transfer-encoding")
                    .map(|v| v.to_ascii_lowercase().contains("chunked"))
                    .unwrap_or(false),
                upgrade: is_websocket_upgrade(&headers),
                if_none_match: header("if-none-match"),
                headers,
            },
            reader,
        ))
    }

    pub(crate) fn is_websocket_upgrade(headers: &[(String, String)]) -> bool {
        let has_token = |name: &str, token: &str| {
            headers
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case(name))
                .any(|(_, v)| {
                    v.split(',')
                        .any(|part| part.trim().eq_ignore_ascii_case(token))
                })
        };
        has_token("connection", "upgrade") && has_token("upgrade", "websocket")
    }

    #[cfg(not(debug_assertions))]
    fn respond(stream: &mut TcpStream, request: &Request) -> std::io::Result<()> {
        if request.method != "GET" && request.method != "HEAD" {
            return write_response(
                stream,
                405,
                "Method Not Allowed",
                "text/plain; charset=utf-8",
                &[],
                b"method not allowed\n",
                false,
                None,
            );
        }

        // Resolve: exact asset -> SPA fallback for extensionless
        // paths -> 404. Traversal attempts resolve to nothing.
        let resolved = asset_key(&request.path).and_then(|key| {
            let asset = SiteAssets::get(&key);
            match asset {
                Some(asset) => Some((key, asset)),
                None if !has_extension(&key) => {
                    SiteAssets::get(INDEX_KEY).map(|a| (INDEX_KEY.to_string(), a))
                }
                None => None,
            }
        });

        let Some((key, asset)) = resolved else {
            return write_response(
                stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                &[],
                b"not found\n",
                request.method == "HEAD",
                None,
            );
        };

        let etag = format!("\"{}\"", hex(&asset.metadata.sha256_hash()));
        if request.if_none_match.as_deref() == Some(etag.as_str()) {
            let _ = write!(
                stream,
                "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n"
            );
            return Ok(());
        }

        let cache_control = if key.starts_with("dist/assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        write_response(
            stream,
            200,
            "OK",
            mime_type(&key),
            cache_control.as_bytes(),
            &asset.data,
            request.method == "HEAD",
            Some(&etag),
        )
    }

    const MAX_STORED_MESSAGES: usize = 100;

    /// Word lists for the username generator service. Kept in the
    /// binary (not the frontend) so generated names come from one
    /// place and stay unique per process via the counter below.
    const USERNAME_ADJECTIVES: &[&str] = &[
        "brave", "calm", "clever", "cozy", "curious", "daring", "eager", "gentle", "happy",
        "jolly", "kind", "lively", "lucky", "merry", "noble", "proud", "quick", "quiet", "silly",
        "swift", "tidy", "vivid", "witty", "zesty",
    ];
    const USERNAME_NOUNS: &[&str] = &[
        "otter", "fox", "owl", "bear", "wolf", "lynx", "heron", "badger", "finch", "gecko",
        "harbor", "island", "juniper", "kestrel", "lagoon", "maple", "nectar", "onyx", "panda",
        "quartz", "raven", "saffron", "tundra", "walnut",
    ];

    static USERNAME_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// One generated username: `{adjective}-{noun}-{n}`, where `n` is
    /// a per-process sequence number, so names never repeat while
    /// this binary runs. Word choice is mixed with a small xorshift
    /// PRNG seeded by the clock and the counter (std has no RNG, and
    /// this only needs variety, not cryptographic quality).
    pub(super) fn username_from_parts(counter: u64, seed: u64) -> String {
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

    /// Serve one Muxio RPC connection over an upgraded WebSocket.
    /// Blocks this connection's thread for the life of the socket.
    fn handle_rpc(stream: TcpStream, reader: BufReader<TcpStream>, request: &Request) {
        let key = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
            .map(|(_, value)| value.trim().to_string())
            .filter(|key| request.method == "GET" && !key.is_empty());
        let Some(key) = key else {
            let mut stream = stream;
            let _ = write_response(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                &[],
                b"expected a WebSocket upgrade to /rpc\n",
                false,
                None,
            );
            return;
        };

        let mut stream = stream;
        let accept = websocket_accept(&key);
        if write!(
            stream,
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .is_err()
        {
            return;
        }
        let _ = stream.flush();
        let _ = stream.set_read_timeout(None);
        let _ = stream.set_nodelay(true);

        let Ok(write_half) = stream.try_clone() else {
            return;
        };
        let write = Arc::new(Mutex::new(write_half));
        // Any bytes the HTTP reader buffered past the headers belong
        // to the WebSocket stream; chain them ahead of the socket.
        let leftover = reader.buffer().to_vec();
        drop(reader);
        let Ok(read_half) = stream.try_clone() else {
            return;
        };
        let source: Box<dyn Read + Send> = if leftover.is_empty() {
            Box::new(read_half)
        } else {
            Box::new(Cursor::new(leftover).chain(read_half))
        };

        let setup = RpcSyncServer::setup(
            Box::new(WsReader::new(source, Arc::clone(&write))),
            Box::new(WsWriter { write }),
        );
        let endpoint = setup.endpoint();
        // Filled in with this connection's own server handle once it
        // starts, so notifications can exclude the sender.
        let self_handle: Arc<Mutex<Option<Weak<RpcSyncServer>>>> = Arc::new(Mutex::new(None));
        let registered = futures_executor::block_on(endpoint.register_prebuffered(
            SendChatMessage::METHOD_ID,
            {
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
            },
        ));
        if let Err(err) = registered {
            eprintln!("warning: could not register Muxio handler: {err}");
            return;
        }

        let recent_registered = futures_executor::block_on(endpoint.register_prebuffered(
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
                GetRecentMessages::encode_response(recent)
                    .map_err(|err| -> BoxError { Box::new(err) })
            },
        ));
        if let Err(err) = recent_registered {
            eprintln!("warning: could not register Muxio history handler: {err}");
            return;
        }

        // Typing presence is a stateless relay: forward each notice
        // to everyone else as a TypingChanged call. Receivers expire
        // notices locally (rpc.ts), so no server-side typing state
        // can go stale when a tab closes mid-type.
        let typing_registered =
            futures_executor::block_on(endpoint.register_prebuffered(SetTyping::METHOD_ID, {
                let self_handle = Arc::clone(&self_handle);
                move |request_bytes, _ctx| {
                    let self_handle = Arc::clone(&self_handle);
                    async move {
                        type BoxError = Box<dyn std::error::Error + Send + Sync>;
                        let notice = SetTyping::decode_request(&request_bytes)
                            .map_err(|err| -> BoxError { Box::new(err) })?;
                        notify_others::<TypingChanged>("typing notice", notice, &self_handle).await;
                        SetTyping::encode_response(true)
                            .map_err(|err| -> BoxError { Box::new(err) })
                    }
                }
            }));
        if let Err(err) = typing_registered {
            eprintln!("warning: could not register Muxio typing handler: {err}");
            return;
        }

        // Username generation service: a tab with no saved author
        // name asks for one; the per-process counter in
        // generate_username() keeps names unique while we run.
        let username_registered = futures_executor::block_on(endpoint.register_prebuffered(
            GenerateUsername::METHOD_ID,
            |request_bytes, _ctx| async move {
                type BoxError = Box<dyn std::error::Error + Send + Sync>;
                GenerateUsername::decode_request(&request_bytes)
                    .map_err(|err| -> BoxError { Box::new(err) })?;
                GenerateUsername::encode_response(generate_username())
                    .map_err(|err| -> BoxError { Box::new(err) })
            },
        ));
        if let Err(err) = username_registered {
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

    /// Read side of the WebSocket adapter: turns masked client frames
    /// into a plain byte stream for the sync Muxio server. Handles
    /// fragmentation, ping -> pong, and close -> EOF.
    struct WsReader {
        source: Box<dyn Read + Send>,
        write: Arc<Mutex<TcpStream>>,
        pending: Vec<u8>,
        pos: usize,
        fragments: Vec<u8>,
    }

    impl WsReader {
        fn new(source: Box<dyn Read + Send>, write: Arc<Mutex<TcpStream>>) -> Self {
            WsReader {
                source,
                write,
                pending: Vec::new(),
                pos: 0,
                fragments: Vec::new(),
            }
        }

        fn read_exact_eof(&mut self, buf: &mut [u8]) -> io::Result<bool> {
            match self.source.read_exact(buf) {
                Ok(()) => Ok(true),
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
                Err(err) => Err(err),
            }
        }

        fn read_message(&mut self) -> io::Result<Option<Vec<u8>>> {
            loop {
                let mut head = [0u8; 2];
                if !self.read_exact_eof(&mut head)? {
                    return Ok(None);
                }
                let fin = head[0] & 0x80 != 0;
                let opcode = head[0] & 0x0f;
                let masked = head[1] & 0x80 != 0;
                let len85 = head[1] & 0x7f;
                let len: usize = match len85 {
                    126 => {
                        let mut ext = [0u8; 2];
                        if !self.read_exact_eof(&mut ext)? {
                            return Ok(None);
                        }
                        u16::from_be_bytes(ext) as usize
                    }
                    127 => {
                        let mut ext = [0u8; 8];
                        if !self.read_exact_eof(&mut ext)? {
                            return Ok(None);
                        }
                        usize::try_from(u64::from_be_bytes(ext)).map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "frame too large")
                        })?
                    }
                    n => n as usize,
                };
                if len > 16 * 1024 * 1024 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "websocket frame too large",
                    ));
                }
                let mut mask = [0u8; 4];
                if masked && !self.read_exact_eof(&mut mask)? {
                    return Ok(None);
                }
                let mut payload = vec![0u8; len];
                if len > 0 && !self.read_exact_eof(&mut payload)? {
                    return Ok(None);
                }
                if masked {
                    for (i, byte) in payload.iter_mut().enumerate() {
                        *byte ^= mask[i % 4];
                    }
                }
                match opcode {
                    0x8 => return Ok(None), // close
                    0x9 => {
                        // ping -> pong (same payload), then keep reading
                        send_ws_frame(&self.write, 0xA, &payload)?;
                    }
                    0xA => {} // pong: ignore
                    0x0 => {
                        self.fragments.extend_from_slice(&payload);
                        if fin {
                            return Ok(Some(std::mem::take(&mut self.fragments)));
                        }
                    }
                    0x1 | 0x2 => {
                        if fin {
                            return Ok(Some(payload));
                        }
                        self.fragments = payload;
                    }
                    other => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("unknown websocket opcode {other}"),
                        ));
                    }
                }
            }
        }
    }

    impl Read for WsReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.pending.len() {
                let Some(message) = self.read_message()? else {
                    return Ok(0);
                };
                self.pending = message;
                self.pos = 0;
            }
            let n = (self.pending.len() - self.pos).min(out.len());
            out[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    /// Write side of the WebSocket adapter: every sync-server emit
    /// chunk becomes one binary WebSocket frame.
    struct WsWriter {
        write: Arc<Mutex<TcpStream>>,
    }

    impl Write for WsWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            send_ws_frame(&self.write, 0x2, buf)?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub(crate) fn encode_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            0..=125 => frame.push(payload.len() as u8),
            126..=65535 => {
                frame.push(126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(payload);
        frame
    }

    fn send_ws_frame(write: &Arc<Mutex<TcpStream>>, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let frame = encode_ws_frame(opcode, payload);
        let mut guard = write
            .lock()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ws writer lock poisoned"))?;
        guard.write_all(&frame)
    }

    pub(crate) fn websocket_accept(key: &str) -> String {
        const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
        base64_encode(&sha1(format!("{key}{GUID}").as_bytes()))
    }

    pub(crate) fn sha1(input: &[u8]) -> [u8; 20] {
        let mut state: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
        let bit_len = (input.len() as u64).wrapping_mul(8);
        let mut msg = input.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());

        for chunk in msg.as_chunks::<64>().0 {
            let mut w = [0u32; 80];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([
                    chunk[i * 4],
                    chunk[i * 4 + 1],
                    chunk[i * 4 + 2],
                    chunk[i * 4 + 3],
                ]);
            }
            for i in 16..80 {
                w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
            }
            let (mut a, mut b, mut c, mut d, mut e) =
                (state[0], state[1], state[2], state[3], state[4]);
            for (i, &word) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                    20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                    _ => (b ^ c ^ d, 0xCA62C1D6),
                };
                let tmp = a
                    .rotate_left(5)
                    .wrapping_add(f)
                    .wrapping_add(e)
                    .wrapping_add(k)
                    .wrapping_add(word);
                e = d;
                d = c;
                c = b.rotate_left(30);
                b = a;
                a = tmp;
            }
            state[0] = state[0].wrapping_add(a);
            state[1] = state[1].wrapping_add(b);
            state[2] = state[2].wrapping_add(c);
            state[3] = state[3].wrapping_add(d);
            state[4] = state[4].wrapping_add(e);
        }

        let mut out = [0u8; 20];
        for (i, word) in state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub(crate) fn base64_encode(data: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b = |i: usize| *chunk.get(i).unwrap_or(&0) as usize;
            let n = (b(0) << 16) | (b(1) << 8) | b(2);
            out.push(ALPHABET[(n >> 18) & 63] as char);
            out.push(ALPHABET[(n >> 12) & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(n >> 6) & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[n & 63] as char
            } else {
                '='
            });
        }
        out
    }

    /// Forward one request to the Vite dev server and stream its
    /// response back. WebSocket upgrades (HMR) become a bidirectional
    /// relay once the handshake is forwarded.
    fn proxy(
        client: &mut TcpStream,
        mut reader: BufReader<TcpStream>,
        request: &Request,
        opts: &Opts,
    ) -> io::Result<()> {
        if request.chunked {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "chunked request body",
            ));
        }
        // Long-lived responses (HMR) must not inherit the 5s read
        // timeout used for the initial request parse.
        let _ = client.set_read_timeout(None);

        let mut backend = TcpStream::connect(("127.0.0.1", opts.dev_port))?;
        let _ = backend.set_nodelay(true);
        backend.write_all(build_backend_request(request, "127.0.0.1", opts.dev_port).as_bytes())?;

        if request.content_length > 0 {
            let mut limited = (&mut reader).take(request.content_length as u64);
            io::copy(&mut limited, &mut backend)?;
        }

        if request.upgrade {
            // Anything the BufReader already pulled off the socket past
            // the headers (usually nothing for a handshake) goes first,
            // then relay both directions on raw clones of the sockets.
            let initial = reader.buffer().to_vec();
            drop(reader);
            backend.write_all(&initial)?;

            let mut client_read = client.try_clone()?;
            let mut backend_write = backend.try_clone()?;
            std::thread::spawn(move || {
                let _ = io::copy(&mut client_read, &mut backend_write);
                let _ = backend_write.shutdown(Shutdown::Both);
            });
            let result = io::copy(&mut backend, client);
            let _ = backend.shutdown(Shutdown::Both);
            let _ = client.shutdown(Shutdown::Both);
            result.map(|_| ())
        } else {
            // The rebuilt request asked for `Connection: close`, so the
            // backend closes after this response and copy() terminates.
            io::copy(&mut backend, client).map(|_| ())
        }
    }

    pub(crate) fn build_backend_request(
        request: &Request,
        backend_host: &str,
        backend_port: u16,
    ) -> String {
        let mut out = format!(
            "{} {} HTTP/1.1\r\nHost: {backend_host}:{backend_port}\r\n",
            request.method, request.target
        );
        for (name, value) in &request.headers {
            // Hop-by-hop / framing headers are rebuilt below; everything
            // else (including Sec-WebSocket-* on upgrade) passes through.
            if matches!(
                name.to_ascii_lowercase().as_str(),
                "host" | "connection" | "content-length" | "transfer-encoding"
            ) {
                continue;
            }
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push_str("\r\n");
        }
        if request.upgrade {
            out.push_str("Connection: Upgrade\r\n");
        } else {
            if request.content_length > 0 {
                out.push_str(&format!("Content-Length: {}\r\n", request.content_length));
            }
            out.push_str("Connection: close\r\n");
        }
        out.push_str("\r\n");
        out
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
                if TcpStream::connect(("127.0.0.1", opts.dev_port)).is_ok() {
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

    #[allow(clippy::too_many_arguments)]
    fn write_response(
        stream: &mut TcpStream,
        status: u16,
        reason: &str,
        content_type: &str,
        cache_control: &[u8],
        body: &[u8],
        head_only: bool,
        etag: Option<&str>,
    ) -> std::io::Result<()> {
        let cache_control = if cache_control.is_empty() {
            "no-cache"
        } else {
            std::str::from_utf8(cache_control).unwrap_or("no-cache")
        };
        let mut headers = format!(
            "HTTP/1.1 {status} {reason}\r\n\
             Content-Type: {content_type}\r\n\
             Content-Length: {}\r\n\
             Cache-Control: {cache_control}\r\n\
             Server: {}\r\n\
             Connection: close\r\n",
            body.len(),
            env!("CARGO_PKG_NAME")
        );
        if let Some(etag) = etag {
            headers.push_str(&format!("ETag: {etag}\r\n"));
        }
        headers.push_str("\r\n");
        stream.write_all(headers.as_bytes())?;
        if !head_only {
            stream.write_all(body)?;
        }
        stream.flush()
    }

    /// Decode `%XX` escapes; malformed escapes pass through unchanged
    /// (they simply will not match any asset key).
    fn percent_decode(input: &str) -> String {
        let bytes = input.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let decoded = if bytes[i] == b'%' && i + 2 < bytes.len() {
                match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                    (Some(hi), Some(lo)) => Some((hi << 4) | lo),
                    _ => None,
                }
            } else {
                None
            };
            match decoded {
                Some(byte) => {
                    out.push(byte);
                    i += 3;
                }
                None => {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn hex_value(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }

    #[cfg(not(debug_assertions))]
    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(not(debug_assertions))]
    #[test]
    fn asset_keys_resolve_and_reject_traversal() {
        assert_eq!(asset_key("/").as_deref(), Some(INDEX_KEY));
        assert_eq!(
            asset_key("/assets/index-abc.js").as_deref(),
            Some("dist/assets/index-abc.js")
        );
        assert_eq!(asset_key("/../etc/passwd"), None);
        assert_eq!(asset_key("/assets/../../secret"), None);
    }

    #[test]
    fn dev_proxy_rebuilds_request_headers() {
        use web::{Request, build_backend_request, is_websocket_upgrade};

        let headers = vec![
            ("Host".to_string(), "127.0.0.1:3000".to_string()),
            ("Connection".to_string(), "keep-alive".to_string()),
            ("Content-Length".to_string(), "0".to_string()),
            ("X-Test".to_string(), "yes".to_string()),
        ];
        assert!(!is_websocket_upgrade(&headers));
        let request = Request {
            method: "GET".to_string(),
            target: "/src/App.tsx?t=1".to_string(),
            path: "/src/App.tsx".to_string(),
            headers,
            content_length: 0,
            chunked: false,
            upgrade: false,
            if_none_match: None,
        };
        let forwarded = build_backend_request(&request, "127.0.0.1", 5173);
        assert!(forwarded.starts_with("GET /src/App.tsx?t=1 HTTP/1.1\r\n"));
        assert!(forwarded.contains("Host: 127.0.0.1:5173\r\n"));
        assert!(forwarded.contains("X-Test: yes\r\n"));
        assert!(forwarded.ends_with("Connection: close\r\n\r\n"));
        assert!(!forwarded.contains("127.0.0.1:3000"));
        assert!(!forwarded.contains("keep-alive"));
    }

    #[test]
    fn dev_proxy_detects_and_preserves_websocket_upgrade() {
        use web::{Request, build_backend_request, is_websocket_upgrade};

        let headers = vec![
            ("Connection".to_string(), "Upgrade".to_string()),
            ("Upgrade".to_string(), "websocket".to_string()),
            (
                "Sec-WebSocket-Key".to_string(),
                "dGhlIHNhbXBsZSBub25jZQ==".to_string(),
            ),
        ];
        assert!(is_websocket_upgrade(&headers));
        let request = Request {
            method: "GET".to_string(),
            target: "/?token=abc".to_string(),
            path: "/".to_string(),
            headers,
            content_length: 0,
            chunked: false,
            upgrade: true,
            if_none_match: None,
        };
        let forwarded = build_backend_request(&request, "127.0.0.1", 5173);
        assert!(forwarded.contains("Upgrade: websocket\r\n"));
        assert!(forwarded.contains("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"));
        assert!(forwarded.ends_with("Connection: Upgrade\r\n\r\n"));
        assert!(!forwarded.contains("Connection: close"));
    }

    #[test]
    fn websocket_accept_matches_rfc6455_vector() {
        use web::websocket_accept;
        // The worked example from RFC 6455 §1.3.
        assert_eq!(
            websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn sha1_known_vectors() {
        use web::sha1;
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha1(b"The quick brown fox jumps over the lazy dog")),
            "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12"
        );
    }

    #[test]
    fn ws_frame_encoding_lengths() {
        use web::encode_ws_frame;
        assert_eq!(encode_ws_frame(0x2, b"hi"), vec![0x82, 2, b'h', b'i']);
        let medium = encode_ws_frame(0x2, &[7u8; 126]);
        assert_eq!(&medium[..4], &[0x82, 126, 0, 126]);
        assert_eq!(medium.len(), 4 + 126);
        let large = encode_ws_frame(0x1, &vec![0u8; 65536]);
        assert_eq!(large[0], 0x81);
        assert_eq!(large[1], 127);
        assert_eq!(&large[2..10], &65536u64.to_be_bytes());
    }

    #[test]
    fn generated_usernames_are_unique_and_well_formed() {
        use std::collections::HashSet;
        use web::username_from_parts;

        let mut seen = HashSet::new();
        for counter in 0..500u64 {
            let name = username_from_parts(counter, 0x1234_5678_9abc_def0 ^ counter);
            assert!(seen.insert(name.clone()), "duplicate username: {name}");
            let mut parts = name.split('-');
            let adjective = parts.next().expect("adjective");
            let noun = parts.next().expect("noun");
            let suffix: u64 = parts
                .next()
                .expect("counter")
                .parse()
                .expect("numeric suffix");
            assert!(!adjective.is_empty() && !noun.is_empty());
            assert_eq!(suffix, counter + 1);
            assert!(parts.next().is_none(), "unexpected extra segment in {name}");
        }
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn mime_types_cover_vite_output() {
        assert!(mime_type("dist/index.html").starts_with("text/html"));
        assert!(mime_type("dist/assets/index-abc.js").starts_with("text/javascript"));
        assert!(mime_type("dist/assets/index-abc.css").starts_with("text/css"));
        assert_eq!(mime_type("dist/favicon.svg"), "image/svg+xml");
    }
}
