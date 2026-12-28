//! Runner endpoint mapping, pure `std`.
//!
//! Compiled binaries are runners: they parse Docker-style
//! `-p`/`--listen` values, bind the physical sockets
//! themselves, and only then hand work to the server.
//! Scripts and child processes never bind a physical port
//! the user named; they declare logical endpoints, and the
//! runner decides what those bind to.
//!
//! - One physical-to-logical mapping ([`EndpointMapping`]):
//!   `outer` is the socket the runner binds, `inner` is the
//!   logical endpoint the server declares.
//! - A binary declares what it exposes with
//!   [`ExposedEndpoint`]; [`validate_exposed`] rejects any
//!   mapping whose inner matches nothing exposed, before a
//!   single socket is bound.
//! - In-process servers serve directly on the claimed
//!   listeners ([`BoundEndpoint::tcp_listener`]); spawned
//!   child servers bind a host-reserved internal loopback
//!   port ([`ephemeral_loopback_port`], handed to the child
//!   as its port argument) and the runner forwards its
//!   claimed listeners to that port
//!   ([`BoundEndpoint::start_proxy`]).
//!
//! No child stdout is scraped for addresses and no socket
//! is inherited, so the same code runs on Linux, macOS,
//! and Windows. Everything here is `std` only: binaries
//! that present flags add the clap `EndpointArgs` from the
//! `docker-embed` facade, service crates never pay for it.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The logical endpoint a mapping targets: a concrete
/// port, or a service name the server calls itself by.
///
/// Display renders the spelling a user typed (`5000` or
/// `web`), for error messages and bind reports.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EndpointRef {
    /// Logical TCP port (never `0`).
    Port(u16),
    /// Logical service name (1-64 chars of
    /// `[A-Za-z0-9_-]` with at least one letter, `-`, or
    /// `_`, so numeric strings never parse as names).
    Name(String),
}

impl fmt::Display for EndpointRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EndpointRef::Port(port) => write!(f, "{port}"),
            EndpointRef::Name(name) => f.write_str(name),
        }
    }
}

/// One logical endpoint a binary exposes, by port and/or
/// name: a mapping's inner matches when it is the exposed
/// port or the exposed name (so `named(5000, "web")`
/// accepts both `-p 8080:5000` and `-p 0:web`).
#[derive(Clone, Debug)]
pub struct ExposedEndpoint {
    port: Option<u16>,
    name: Option<String>,
}

impl ExposedEndpoint {
    /// Expose one concrete inner port.
    pub fn port(port: u16) -> Self {
        Self {
            port: Some(port),
            name: None,
        }
    }

    /// Expose one inner port under both its number and a
    /// service name.
    pub fn named(port: u16, name: impl Into<String>) -> Self {
        Self {
            port: Some(port),
            name: Some(name.into()),
        }
    }

    /// Whether this exposed endpoint covers `inner`.
    pub fn matches(&self, inner: &EndpointRef) -> bool {
        match inner {
            EndpointRef::Port(port) => self.port == Some(*port),
            EndpointRef::Name(name) => self.name.as_deref() == Some(name.as_str()),
        }
    }

    /// The canonical [`EndpointRef`] targeting this
    /// endpoint: its name when named, else its port.
    /// `None` only for the (unconstructible through the
    /// public constructors) endpoint with neither a name
    /// nor a port.
    pub fn endpoint_ref(&self) -> Option<EndpointRef> {
        if let Some(name) = &self.name {
            Some(EndpointRef::Name(name.clone()))
        } else {
            self.port.map(EndpointRef::Port)
        }
    }
}

impl fmt::Display for ExposedEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.port, &self.name) {
            (Some(port), Some(name)) => write!(f, "{port}/{name}"),
            (Some(port), None) => write!(f, "{port}"),
            (None, Some(name)) => f.write_str(name),
            (None, None) => f.write_str("<unnameable>"),
        }
    }
}

/// Reject every mapping whose inner endpoint matches
/// nothing in `exposed` (TCP only; there is no other
/// protocol here). Call before binding anything, so a
/// typo fails fast instead of half-binding the valid
/// mappings first.
pub fn validate_exposed(
    mappings: &[EndpointMapping],
    exposed: &[ExposedEndpoint],
) -> Result<(), String> {
    for mapping in mappings {
        if !exposed.iter().any(|e| e.matches(&mapping.inner)) {
            let list = exposed
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let list = if list.is_empty() {
                "nothing".to_string()
            } else {
                list
            };
            return Err(format!(
                "unknown inner endpoint {} (this binary exposes: {list})",
                mapping.inner
            ));
        }
    }
    Ok(())
}

/// One physical-to-logical endpoint mapping (`-p`/
/// `--listen`).
#[derive(Clone, Debug)]
pub struct EndpointMapping {
    /// Socket the runner binds.
    pub outer: SocketAddr,
    /// Logical endpoint the server declares.
    pub inner: EndpointRef,
}

impl EndpointMapping {
    /// `--listen` mapping: expose `addr` as its own port
    /// endpoint on exactly that interface.
    pub fn listen(outer: SocketAddr) -> Self {
        Self {
            inner: EndpointRef::Port(outer.port()),
            outer,
        }
    }

    /// Parse one `-p` value: `[host:]outer:inner`, where
    /// a bare numeric value is the shorthand `--publish`
    /// form with an ephemeral loopback outer (`-p 5000`),
    /// an empty outer or empty host means an ephemeral
    /// loopback port (`-p :5000`, `-p 127.0.0.1::5000`,
    /// `-p [::1]::5000`), and a bare outer port binds
    /// loopback, never all interfaces (spell
    /// `0.0.0.0:outer:inner` to expose). Flag lexing
    /// (attached `-p<value>`, `--publish=<value>`) is the
    /// caller's clap parser's job; this validates the
    /// value shape.
    pub fn parse_publish(raw: &str) -> Result<Self, String> {
        let text = raw.trim();
        // Bare shorthand (`-p 5000`, `-p 5000/tcp`): no outer
        // colon at all yet, so the Docker `/tcp` suffix must
        // be peeled before the digit check (`parse_inner`
        // also accepts it on the long spelling).
        let bare = text.strip_suffix("/tcp").unwrap_or(text);
        if !bare.is_empty() && !text.contains(':') && bare.chars().all(|ch| ch.is_ascii_digit()) {
            return Ok(Self {
                outer: loopback(0),
                inner: parse_inner(text, raw)?,
            });
        }
        let (outer, inner_text) = split_publish(text, raw)?;
        Ok(Self {
            outer,
            inner: parse_inner(inner_text, raw)?,
        })
    }

    /// Parse one `--listen [host:]port` value: a bare port
    /// binds loopback, otherwise a full socket address.
    /// Port `0` is rejected (an exposed ephemeral port has
    /// no stable inner key; use `-p 0:<inner>`).
    pub fn parse_listen(raw: &str) -> Result<Self, String> {
        let text = raw.trim();
        let outer = if text.chars().all(|ch| ch.is_ascii_digit()) {
            let port: u16 = text
                .parse()
                .map_err(|_| format!("--listen value {raw:?} has invalid port {text:?}"))?;
            if port == 0 {
                return Err(
                    "--listen 0 is reserved for ephemeral outer ports; use -p 0:<inner>".into(),
                );
            }
            loopback(port)
        } else {
            let addr: SocketAddr = text
                .parse()
                .map_err(|_| format!("--listen value {raw:?} has invalid address {text:?}"))?;
            if addr.port() == 0 {
                return Err(
                    "--listen 0 is reserved for ephemeral outer ports; use -p 0:<inner>".into(),
                );
            }
            addr
        };
        Ok(EndpointMapping::listen(outer))
    }
}

fn loopback(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

/// Split a `-p` value into its outer socket and inner
/// text. Bracketed IPv6 hosts keep their colons; every
/// other form splits from the right, because the inner
/// endpoint never contains a colon beyond an optional
/// `tcp:` qualifier.
fn split_publish<'a>(text: &'a str, raw: &str) -> Result<(SocketAddr, &'a str), String> {
    let shape = || format!("-p value {raw:?} needs [host:]outer:inner");
    if let Some(bracketed) = text.strip_prefix('[') {
        let close = bracketed.find(']').ok_or_else(shape)?;
        let host: IpAddr = bracketed[..close].parse().map_err(|_| {
            format!(
                "-p value {raw:?} has invalid outer host {:?}",
                &bracketed[..close]
            )
        })?;
        let rest = bracketed[close + 1..].strip_prefix(':').ok_or_else(shape)?;
        if let Some(inner) = rest.strip_prefix(':') {
            return Ok((SocketAddr::new(host, 0), inner));
        }
        let (port_text, inner) = rest.rsplit_once(':').ok_or_else(shape)?;
        let (port_text, inner) = strip_protocol_qualifier(rest, port_text, inner);
        let port: u16 = port_text
            .parse()
            .map_err(|_| format!("-p value {raw:?} has invalid outer port {port_text:?}"))?;
        return Ok((SocketAddr::new(host, port), inner));
    }
    let (head, inner) = text.rsplit_once(':').ok_or_else(shape)?;
    let (head, inner) = strip_protocol_qualifier(text, head, inner);
    if head.is_empty() {
        return Ok((loopback(0), inner));
    }
    if let Some(host_text) = head.strip_suffix(':') {
        // `<host>::<inner>`: empty outer port.
        if host_text.is_empty() {
            return Ok((loopback(0), inner));
        }
        let host: IpAddr = host_text
            .parse()
            .map_err(|_| format!("-p value {raw:?} has invalid outer host {host_text:?}"))?;
        return Ok((SocketAddr::new(host, 0), inner));
    }
    if let Some((host_text, port_text)) = head.rsplit_once(':') {
        let host = if host_text.is_empty() {
            loopback(0).ip()
        } else {
            host_text
                .parse()
                .map_err(|_| format!("-p value {raw:?} has invalid outer host {host_text:?}"))?
        };
        let port: u16 = port_text
            .parse()
            .map_err(|_| format!("-p value {raw:?} has invalid outer port {port_text:?}"))?;
        return Ok((SocketAddr::new(host, port), inner));
    }
    let port: u16 = head
        .parse()
        .map_err(|_| format!("-p value {raw:?} has invalid outer address {head:?}"))?;
    Ok((loopback(port), inner))
}

/// Right-splitting a value with a protocol qualifier
/// (`0:tcp:5000`) puts the qualifier at the end of the
/// head; move it back onto the inner text, where
/// [`parse_inner`] accepts `tcp:` and rejects `udp:`.
fn strip_protocol_qualifier<'a>(
    full: &'a str,
    head: &'a str,
    inner: &'a str,
) -> (&'a str, &'a str) {
    for qualifier in ["tcp", "udp"] {
        if head == qualifier || head.ends_with(&format!(":{qualifier}")) {
            let start = head.len() - qualifier.len();
            let outer_head = if start == 0 { "" } else { &full[..start - 1] };
            return (outer_head, &full[start..]);
        }
    }
    (head, inner)
}

/// Parse the inner half of a `-p` value: bare digits are
/// a port (`1`-`65535`; `0` belongs to the outer side),
/// anything else must be a service name. The standard
/// Docker protocol suffix is accepted and dropped
/// (`5000/tcp`, `web/tcp`), as is the non-standard `tcp:`
/// prefix qualifier; `udp` in either spelling is rejected
/// because every endpoint here is TCP.
fn parse_inner(text: &str, raw: &str) -> Result<EndpointRef, String> {
    let text = text.trim();
    if text.ends_with("/udp") || text.starts_with("udp:") {
        return Err(format!(
            "-p value {raw:?} uses udp, but endpoints are TCP only"
        ));
    }
    // Strip the `tcp:` qualifier first, then a single
    // trailing `/tcp`: `5000/tcp`, `tcp:5000`, and the
    // mixed `tcp:5000/tcp` all parse, while a doubled
    // suffix (`5000/tcp/tcp`) keeps a `/` and is rejected
    // below as an invalid endpoint.
    let text = if let Some(rest) = text.strip_prefix("tcp:") {
        rest
    } else {
        text
    };
    let text = text.strip_suffix("/tcp").unwrap_or(text);
    if text.is_empty() {
        return Err(format!("-p value {raw:?} has an empty inner endpoint"));
    }
    if text.chars().all(|ch| ch.is_ascii_digit()) {
        let port: u16 = text
            .parse()
            .map_err(|_| format!("-p value {raw:?} has invalid inner port {text:?}"))?;
        if port == 0 {
            return Err(format!(
                "-p value {raw:?} inner port 0 is not an endpoint; use 0 on the outer side for an ephemeral port"
            ));
        }
        return Ok(EndpointRef::Port(port));
    }
    let valid_name = text.len() <= 64
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        && text
            .chars()
            .any(|ch| ch.is_ascii_alphabetic() || ch == '-' || ch == '_');
    if !valid_name || text == "localhost" {
        return Err(format!(
            "-p value {raw:?} has invalid inner endpoint {text:?}"
        ));
    }
    Ok(EndpointRef::Name(text.to_string()))
}

/// Runner-bound endpoints: one claimed listener per
/// mapping, kept alive for as long as the listeners
/// serve. Multiple mappings may share one inner endpoint
/// (two outer ports published to the same server); each
/// still gets its own bound socket.
pub struct BoundEndpoints {
    endpoints: Vec<BoundEndpoint>,
}

/// One claimed (pre-bound) physical socket and the
/// logical endpoint it was bound for.
pub struct BoundEndpoint {
    inner: EndpointRef,
    addr: SocketAddr,
    listener: Arc<TcpListener>,
    /// Set on drop to stop every proxy accept thread
    /// started from this endpoint (see `start_proxy`).
    shutdown: Arc<AtomicBool>,
    /// Join handles of proxy accept threads started from
    /// this endpoint, so dropping the endpoint wakes and
    /// joins them (releasing the listening socket)
    /// instead of leaking a detached accept loop.
    proxy_threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// Live proxied-connection count for this endpoint,
    /// shared by every `start_proxy` call from it (so the
    /// [`MAX_PROXY_CONNECTIONS`] cap is per endpoint, not
    /// per accept thread).
    active: Arc<AtomicUsize>,
}

impl Drop for BoundEndpoint {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let threads: Vec<std::thread::JoinHandle<()>> = self
            .proxy_threads
            .lock()
            .map(|mut threads| std::mem::take(&mut *threads))
            .unwrap_or_default();
        if !threads.is_empty() {
            // Wake each blocked accept with a throwaway
            // connection (one per accept thread), then join
            // so the accept threads drop their listener
            // clones and the bound socket is released
            // before this drop returns. In-flight proxied
            // connections observe `shutdown` on their poll
            // tick and end within that tick.
            wake_and_join(threads, wake_addr(self.addr));
        }
    }
}

/// Loopback form of `addr` for waking a blocked accept:
/// an unspecified bind address (`0.0.0.0`/`::`) is reached
/// via loopback on the same port.
fn wake_addr(addr: SocketAddr) -> SocketAddr {
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), addr.port())
        }
        _ => addr,
    }
}

/// Send one wake-up connection per thread, then join.
/// A wake that cannot connect (interface down, packet
/// filtering, exhausted ephemeral ports) gets only a
/// bounded grace poll, then its handle drops and detaches
/// instead of hanging the caller forever on `accept()`.
fn wake_and_join(threads: Vec<std::thread::JoinHandle<()>>, wake: SocketAddr) {
    let woke: Vec<bool> = threads
        .iter()
        .map(|_| TcpStream::connect_timeout(&wake, Duration::from_millis(200)).is_ok())
        .collect();
    for (thread, woke) in threads.into_iter().zip(woke) {
        if woke {
            let _ = thread.join();
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

/// `addr` rewritten for display/opening in a browser: an
/// unspecified bind address (`0.0.0.0`/`::`) is not
/// routable, so it becomes the matching loopback address.
/// Every other address is returned unchanged.
pub fn browser_addr(addr: SocketAddr) -> SocketAddr {
    wake_addr(addr)
}

/// `http://` URL for `addr` with [`browser_addr`]
/// normalization, for printing or passing to a browser
/// opener (`http://127.0.0.1:3000` for a `0.0.0.0:3000`
/// bind, `http://[::1]:3000` for `[::]:3000`).
pub fn browser_url(addr: SocketAddr) -> String {
    format!("http://{}", browser_addr(addr))
}

impl BoundEndpoint {
    /// Logical endpoint this socket was bound for.
    pub fn inner(&self) -> &EndpointRef {
        &self.inner
    }

    /// Real bound address (ephemeral outer ports resolved).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// A std listener sharing this socket, for in-process
    /// servers that bind through their own stack (their
    /// `from_std` conversion claims the same kernel socket;
    /// nothing re-binds).
    pub fn tcp_listener(&self) -> io::Result<TcpListener> {
        self.listener.try_clone()
    }

    /// Forward this socket's connections to a spawned
    /// child's internal loopback address.
    ///
    /// The accept thread is owned by this endpoint:
    /// dropping the endpoint (with its `BoundEndpoints`)
    /// signals shutdown, wakes the blocked accept, joins
    /// the thread, and releases the bound socket. In-flight
    /// connections observe the same shutdown flag on their
    /// poll tick and close promptly. Active connections
    /// are bounded (see [`MAX_PROXY_CONNECTIONS`]) across
    /// every proxy started from this endpoint.
    pub fn start_proxy(&self, target: SocketAddr) {
        let thread = start_proxy_inner(
            Arc::clone(&self.listener),
            target,
            Arc::clone(&self.shutdown),
            Arc::clone(&self.active),
        );
        if let Ok(mut threads) = self.proxy_threads.lock() {
            threads.push(thread);
        }
    }
}

impl BoundEndpoints {
    /// All claimed endpoints, in mapping order.
    pub fn endpoints(&self) -> &[BoundEndpoint] {
        &self.endpoints
    }

    /// Whether no mapping was bound.
    pub fn is_empty(&self) -> bool {
        self.endpoints.is_empty()
    }

    /// First claimed endpoint (single-server binaries).
    pub fn primary(&self) -> Option<&BoundEndpoint> {
        self.endpoints.first()
    }

    /// Real bound address of the first endpoint.
    pub fn addr(&self) -> Option<SocketAddr> {
        self.primary().map(BoundEndpoint::addr)
    }

    /// Real bound address of the first endpoint matching
    /// `exposed` (a binary's public web address, say).
    pub fn addr_for(&self, exposed: &ExposedEndpoint) -> Option<SocketAddr> {
        self.endpoints
            .iter()
            .find(|e| exposed.matches(e.inner()))
            .map(BoundEndpoint::addr)
    }

    /// Claimed listeners for every endpoint matching
    /// `exposed`, in mapping order: the sockets an
    /// in-process server serves on when several outer
    /// ports publish to one inner endpoint.
    pub fn listeners_for(&self, exposed: &ExposedEndpoint) -> io::Result<Vec<TcpListener>> {
        self.endpoints
            .iter()
            .filter(|e| exposed.matches(e.inner()))
            .map(BoundEndpoint::tcp_listener)
            .collect()
    }
}

/// Bind every mapping with plain `std` sockets. Binding
/// fails fast (`EADDRINUSE` surfaces before any server
/// starts); a failed bind drops the listeners already
/// bound by this call, so nothing is left half-bound.
/// Duplicate inner endpoints bind one socket each, so
/// `-p 8080:5000 -p 8081:5000` serves on both.
pub fn bind_mappings(mappings: &[EndpointMapping]) -> Result<BoundEndpoints, String> {
    let mut endpoints = Vec::with_capacity(mappings.len());
    for mapping in mappings {
        let listener = TcpListener::bind(mapping.outer).map_err(|err| {
            format!(
                "failed to bind {} for inner {}: {err}",
                mapping.outer, mapping.inner
            )
        })?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("failed to read bound address for {}: {err}", mapping.outer))?;
        endpoints.push(BoundEndpoint {
            inner: mapping.inner.clone(),
            addr,
            listener: Arc::new(listener),
            shutdown: Arc::new(AtomicBool::new(false)),
            proxy_threads: Mutex::new(Vec::new()),
            active: Arc::new(AtomicUsize::new(0)),
        });
    }
    Ok(BoundEndpoints { endpoints })
}

/// Reserve a free loopback port for a spawned child:
/// bind `127.0.0.1:0`, read the assigned port, release.
/// The child binds that number itself; the tiny window
/// between release and bind is the standard reservation
/// race, closed enough for a same-host child the runner
/// spawns immediately. The runner keeps the authoritative
/// address (no child stdout scraping) and forwards to it.
pub fn ephemeral_loopback_port() -> io::Result<u16> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    Ok(listener.local_addr()?.port())
}

/// Poll until `addr` accepts a TCP connection or the
/// timeout elapses. For spawned children that need a
/// moment to start listening on their reserved port;
/// callers gate proxying on this so early connections
/// are not refused.
pub fn wait_until_accepting(addr: SocketAddr, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Maximum simultaneously proxied connections per
/// endpoint. Bursts beyond this are dropped cleanly
/// instead of exhausting OS threads.
pub const MAX_PROXY_CONNECTIONS: usize = 64;

/// Timeout for connecting a proxied connection to its
/// target.
pub const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Per-read poll timeout on both sides of a proxied
/// connection. Reads are retried on timeout (a direction
/// legitimately idle for minutes, a Vite HMR WebSocket
/// receiving no client frames or an SSE stream between
/// events, is still a live connection), so this only
/// bounds how promptly the copy loops notice the shared
/// shutdown flag and shared idle deadline.
pub const PROXY_POLL_TIMEOUT: Duration = Duration::from_millis(250);

/// Write timeout applied to both sides of a proxied
/// connection, so a receiver that never drains cannot pin
/// a sender thread forever.
pub const PROXY_IO_TIMEOUT: Duration = Duration::from_secs(60);

/// A proxied connection in which *neither* direction has
/// moved a byte for this long is treated as dead when the
/// owner has not signalled shutdown either; activity in
/// either direction refreshes the deadline for both.
pub const PROXY_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Accept on a runner-bound listener forever, spawning
/// one forwarding thread-pair per connection (bounded by
/// [`MAX_PROXY_CONNECTIONS`]). Detached on purpose: the
/// caller handed over bare listener ownership, so process
/// exit (main returning) ends the loop. Prefer
/// [`BoundEndpoint::start_proxy`], whose accept thread is
/// tied to the endpoint's lifetime. Accept errors back
/// off briefly instead of spinning.
pub fn start_proxy(listener: Arc<TcpListener>, target: SocketAddr) {
    // No owner can signal this one: the flag is shared only
    // with the accept thread, which observes it forever
    // false and runs until process exit.
    let _ = start_proxy_inner(
        listener,
        target,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
}

/// Shutdown-aware proxy loop: accepts until `shutdown` is
/// set (the endpoint's drop wakes the blocked accept with
/// a throwaway connection, which the loop recognizes and
/// exits on, dropping its listener clone). Returns the
/// accept thread's handle for the owner to join.
fn start_proxy_inner(
    listener: Arc<TcpListener>,
    target: SocketAddr,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !shutdown.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((client, _)) => {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    // Atomic acquire: `try_update` folds the
                    // cap check and the increment into one
                    // operation (a load-then-add pair races when
                    // accept threads share the counter).
                    let acquired =
                        active.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                            (count < MAX_PROXY_CONNECTIONS).then_some(count + 1)
                        });
                    if acquired.is_err() {
                        // Bounded semaphore full: clean drop,
                        // no thread spent on this connection.
                        continue;
                    }
                    let guard = ActiveGuard(Arc::clone(&active));
                    let conn_shutdown = Arc::clone(&shutdown);
                    let spawned = std::thread::Builder::new()
                        .spawn(move || proxy_connection(client, target, guard, conn_shutdown));
                    if spawned.is_err() {
                        // Thread creation refused (resource
                        // exhaustion): `guard` drops with the
                        // closure, releasing the slot.
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    })
}

/// Releases one active-connection slot on drop.
struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

// Forward bytes both ways between one accepted client and
// the target until either side closes, then shut both
// writes down so the peer sees EOF instead of a hang. The
// dial is time-bounded, writes are time-bounded
// (`PROXY_IO_TIMEOUT`), and reads poll (`PROXY_POLL_TIMEOUT`)
// so the loops observe the endpoint's `shutdown` within one
// tick and a direction idle for minutes (HMR WebSocket, SSE)
// does not read as a dead connection: only inactivity in
// *both* directions past `PROXY_IDLE_TIMEOUT` ends the
// connection on its own. `_guard` holds the active slot
// until both directions finish.
fn proxy_connection(
    mut client: TcpStream,
    target: SocketAddr,
    _guard: ActiveGuard,
    shutdown: Arc<AtomicBool>,
) {
    let Ok(mut upstream) = TcpStream::connect_timeout(&target, PROXY_CONNECT_TIMEOUT) else {
        return;
    };
    let _ = client.set_read_timeout(Some(PROXY_POLL_TIMEOUT));
    let _ = client.set_write_timeout(Some(PROXY_IO_TIMEOUT));
    let _ = upstream.set_read_timeout(Some(PROXY_POLL_TIMEOUT));
    let _ = upstream.set_write_timeout(Some(PROXY_IO_TIMEOUT));
    let Ok(mut client_read) = client.try_clone() else {
        return;
    };
    let Ok(mut upstream_write) = upstream.try_clone() else {
        return;
    };
    // Shared last-activity stamp (milliseconds since this
    // connection dialled): either direction's progress
    // refreshes it for both, which is what keeps a
    // one-direction-silent stream alive.
    let started = Instant::now();
    let last_activity = Arc::new(AtomicU64::new(0));
    let back_shutdown = Arc::clone(&shutdown);
    let back_activity = Arc::clone(&last_activity);
    let back = std::thread::Builder::new().spawn(move || {
        let _ = copy_polling(
            &mut upstream,
            &mut client,
            &back_shutdown,
            &back_activity,
            started,
        );
        let _ = client.shutdown(Shutdown::Write);
    });
    let Ok(back) = back else {
        return;
    };
    let _ = copy_polling(
        &mut client_read,
        &mut upstream_write,
        &shutdown,
        &last_activity,
        started,
    );
    let _ = upstream_write.shutdown(Shutdown::Write);
    let _ = back.join();
}

/// Copy `src` to `dst` in poll-sized reads. A read timeout
/// (`WouldBlock`/`TimedOut` from the short
/// `PROXY_POLL_TIMEOUT`) is not an error: the loop retries
/// unless the endpoint is shutting down (checked every
/// tick, Acquire) or neither direction has moved a byte
/// for `PROXY_IDLE_TIMEOUT`. A graceful EOF returns `Ok`
/// so the caller's half-close (`shutdown(Write)` on the
/// peer) leaves the reverse direction free to finish
/// delivering a response.
fn copy_polling(
    src: &mut TcpStream,
    dst: &mut TcpStream,
    shutdown: &AtomicBool,
    last_activity: &AtomicU64,
    started: Instant,
) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    loop {
        if shutdown.load(Ordering::Acquire) {
            return Ok(());
        }
        match src.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(count) => {
                last_activity.store(started.elapsed().as_millis() as u64, Ordering::Release);
                dst.write_all(&buf[..count])?;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if shutdown.load(Ordering::Acquire) {
                    return Ok(());
                }
                // Load the shared stamp *before* sampling
                // elapsed, and saturate: the other direction's
                // thread can store a timestamp newer than this
                // sample (it read bytes while this thread woke
                // from its poll), and a plain subtraction would
                // underflow, panicking in debug builds and
                // wrapping to a huge idle duration in release.
                let last_ms = last_activity.load(Ordering::Acquire);
                let now_ms = started.elapsed().as_millis() as u64;
                let idle_ms = now_ms.saturating_sub(last_ms);
                if Duration::from_millis(idle_ms) >= PROXY_IDLE_TIMEOUT {
                    return Ok(());
                }
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_values_parse_docker_style() {
        // Named and numbered inners, ephemeral outer.
        let published = EndpointMapping::parse_publish("0:web").expect("parse -p 0:web");
        assert_eq!(published.outer, loopback(0));
        assert_eq!(published.inner, EndpointRef::Name("web".to_string()));

        let published = EndpointMapping::parse_publish("127.0.0.1:8080:5000")
            .expect("parse -p host:outer:inner");
        assert_eq!(published.outer, SocketAddr::from(([127, 0, 0, 1], 8080)));
        assert_eq!(published.inner, EndpointRef::Port(5000));

        // Bare outer port binds loopback.
        let published = EndpointMapping::parse_publish("8080:5000").expect("parse -p outer:inner");
        assert_eq!(published.outer, SocketAddr::from(([127, 0, 0, 1], 8080)));

        // Shorthand: bare inner port, ephemeral loopback outer.
        let published = EndpointMapping::parse_publish("5000").expect("parse -p 5000");
        assert_eq!(published.outer, loopback(0));
        assert_eq!(published.inner, EndpointRef::Port(5000));

        // Empty outer, with and without a host.
        for value in [":5000", "127.0.0.1::5000"] {
            let published = EndpointMapping::parse_publish(value).expect("parse empty outer");
            assert_eq!(published.outer, loopback(0), "{value}");
            assert_eq!(published.inner, EndpointRef::Port(5000), "{value}");
        }

        // Bracketed IPv6 hosts.
        let v6: IpAddr = "::1".parse().unwrap();
        let published = EndpointMapping::parse_publish("[::1]::5000").expect("parse [::1]::inner");
        assert_eq!(published.outer, SocketAddr::new(v6, 0));
        let published =
            EndpointMapping::parse_publish("[::1]:8080:5000").expect("parse [::1]:outer:inner");
        assert_eq!(published.outer, SocketAddr::new(v6, 8080));

        // All-interfaces spelling stays explicit.
        let published =
            EndpointMapping::parse_publish("0.0.0.0:8080:5000").expect("parse 0.0.0.0 outer");
        assert_eq!(published.outer, SocketAddr::from(([0, 0, 0, 0], 8080)));

        // tcp: qualifier accepted, udp: rejected.
        let published = EndpointMapping::parse_publish("0:tcp:5000").expect("parse tcp: inner");
        assert_eq!(published.inner, EndpointRef::Port(5000));
        assert!(EndpointMapping::parse_publish("0:udp:53").is_err());

        // Standard Docker `/tcp` suffix accepted in every
        // spelling; `/udp` rejected.
        for value in [
            "8080:5000/tcp",
            "0:web/tcp",
            "5000/tcp",
            "8080:tcp:5000/tcp",
        ] {
            let published = EndpointMapping::parse_publish(value)
                .unwrap_or_else(|err| panic!("{value} should parse: {err}"));
            let expected = if value.contains("web") {
                EndpointRef::Name("web".to_string())
            } else {
                EndpointRef::Port(5000)
            };
            assert_eq!(published.inner, expected, "{value}");
        }
        assert_eq!(
            EndpointMapping::parse_publish("8080:5000/tcp")
                .expect("outer with /tcp inner")
                .outer,
            SocketAddr::from(([127, 0, 0, 1], 8080))
        );
        assert!(EndpointMapping::parse_publish("8080:5000/udp").is_err());
        assert!(EndpointMapping::parse_publish("8080:web/udp").is_err());
        assert!(EndpointMapping::parse_publish("5000/udp").is_err());
        // A doubled suffix is malformed, not stripped twice.
        assert!(EndpointMapping::parse_publish("8080:5000/tcp/tcp").is_err());
        assert!(EndpointMapping::parse_publish("8080:web/tcp/tcp").is_err());

        assert!(EndpointMapping::parse_publish("nope").is_err());
        assert!(EndpointMapping::parse_publish("8080:").is_err());
        assert!(EndpointMapping::parse_publish("8080:0").is_err());
        assert!(EndpointMapping::parse_publish("notaport:5000").is_err());
    }

    #[test]
    fn listen_values_parse_like_a_socket_address() {
        let listening = EndpointMapping::parse_listen("127.0.0.1:9000").expect("parse --listen");
        assert_eq!(listening.outer, SocketAddr::from(([127, 0, 0, 1], 9000)));
        assert_eq!(listening.inner, EndpointRef::Port(9000));

        let listening = EndpointMapping::parse_listen("9000").expect("bare --listen port");
        assert_eq!(listening.outer, SocketAddr::from(([127, 0, 0, 1], 9000)));

        assert!(EndpointMapping::parse_listen("0").is_err());
        assert!(EndpointMapping::parse_listen("127.0.0.1:0").is_err());
        assert!(EndpointMapping::parse_listen("nope").is_err());
    }

    #[test]
    fn exposed_validation_accepts_port_and_name_spellings() {
        let web = ExposedEndpoint::named(5000, "web");
        let exposed = [web.clone()];
        for value in ["0:5000", "0:web", "8080:5000"] {
            let mapping = EndpointMapping::parse_publish(value).expect("parse publish");
            validate_exposed(std::slice::from_ref(&mapping), &exposed)
                .unwrap_or_else(|err| panic!("{value} should validate: {err}"));
        }
        let stray = EndpointMapping::parse_publish("8080:9999").expect("parse stray");
        let err = validate_exposed(std::slice::from_ref(&stray), &exposed)
            .expect_err("unknown inner must be rejected");
        assert!(err.contains("9999"), "error names the inner: {err}");
        assert!(
            err.contains("5000/web"),
            "error lists the exposed set: {err}"
        );
        assert!(web.matches(&EndpointRef::Port(5000)));
        assert!(web.matches(&EndpointRef::Name("web".to_string())));
        assert!(!web.matches(&EndpointRef::Port(5173)));
        // The canonical ref prefers the name, else the port.
        assert_eq!(
            web.endpoint_ref(),
            Some(EndpointRef::Name("web".to_string()))
        );
        assert_eq!(
            ExposedEndpoint::port(5000).endpoint_ref(),
            Some(EndpointRef::Port(5000))
        );
    }

    #[test]
    fn bound_mapping_proxies_to_internal_listener() {
        // Internal server on a host-reserved port.
        let internal_port = ephemeral_loopback_port().expect("reserve internal port");
        let internal_addr = SocketAddr::from(([127, 0, 0, 1], internal_port));
        let upstream = TcpListener::bind(internal_addr).expect("bind upstream");
        std::thread::spawn(move || {
            let (mut stream, _) = upstream.accept().expect("upstream accept");
            let mut buf = [0u8; 64];
            let _ = stream.read(&mut buf);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .expect("upstream write");
        });

        // Runner-bound outer socket on an ephemeral port.
        let mapping = EndpointMapping::parse_publish("0:web").expect("parse -p 0:web");
        let bound = bind_mappings(std::slice::from_ref(&mapping)).expect("bind mappings");
        let outer = bound.addr().expect("outer addr");
        assert_ne!(outer.port(), 0, "ephemeral outer port was not resolved");
        bound
            .primary()
            .expect("primary endpoint")
            .start_proxy(internal_addr);

        let mut stream = TcpStream::connect(outer).expect("connect outer");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .expect("write request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        assert!(response.contains("200 OK"), "response: {response}");
        assert!(response.ends_with("ok"), "response: {response}");
    }

    #[test]
    fn duplicate_inner_publishes_each_bind_and_serve() {
        // Two outer ports published to one inner endpoint:
        // both must bind (never bound-and-abandoned) and
        // both must reach the same internal listener.
        let internal_port = ephemeral_loopback_port().expect("reserve internal port");
        let internal_addr = SocketAddr::from(([127, 0, 0, 1], internal_port));
        let upstream = TcpListener::bind(internal_addr).expect("bind upstream");
        std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = upstream.accept().expect("upstream accept");
                // Read the request before responding and
                // closing: closing with unread received data
                // sends RST, which on Windows can discard the
                // response already buffered at the client.
                let mut buf = [0u8; 64];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"ok");
            }
        });

        let mappings = [
            EndpointMapping::parse_publish("0:5000").expect("parse first publish"),
            EndpointMapping::parse_publish("0:5000").expect("parse second publish"),
        ];
        let bound = bind_mappings(&mappings).expect("bind duplicate-inner mappings");
        assert_eq!(bound.endpoints().len(), 2);
        let first = bound.endpoints()[0].addr();
        let second = bound.endpoints()[1].addr();
        assert_ne!(first.port(), 0);
        assert_ne!(second.port(), 0);
        assert_ne!(first, second, "each publish binds its own socket");
        for endpoint in bound.endpoints() {
            endpoint.start_proxy(internal_addr);
        }
        for outer in [first, second] {
            let mut stream = TcpStream::connect(outer).expect("connect outer");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            stream.write_all(b"GET / HTTP/1.1\r\n\r\n").expect("write");
            let mut response = String::new();
            stream.read_to_string(&mut response).expect("read response");
            assert!(response.ends_with("ok"), "response via {outer}: {response}");
        }
    }

    #[test]
    fn browser_url_normalizes_wildcard_binds() {
        assert_eq!(
            browser_url(SocketAddr::from(([0, 0, 0, 0], 3000))),
            "http://127.0.0.1:3000"
        );
        assert_eq!(
            browser_url(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 3000)),
            "http://[::1]:3000"
        );
        // Concrete addresses pass through unchanged.
        assert_eq!(
            browser_url(SocketAddr::from(([127, 0, 0, 1], 8080))),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn dropping_bound_endpoints_stops_proxy_and_releases_port() {
        let mapping = EndpointMapping::parse_publish("0:web").expect("parse -p 0:web");
        let bound = bind_mappings(std::slice::from_ref(&mapping)).expect("bind mappings");
        let outer = bound.addr().expect("outer addr");
        let dead_port = ephemeral_loopback_port().expect("reserve dead port");
        bound
            .primary()
            .expect("primary endpoint")
            .start_proxy(SocketAddr::from(([127, 0, 0, 1], dead_port)));
        drop(bound);
        // The accept thread was woken and joined on drop,
        // so the bound socket is released synchronously:
        // nothing accepts there any more and the port can
        // be re-bound immediately.
        assert!(
            TcpStream::connect_timeout(&outer, Duration::from_millis(200)).is_err(),
            "{outer} should refuse connections after the proxy stopped"
        );
        let _rebound = TcpListener::bind(outer).expect("outer port released on drop");
    }

    #[test]
    fn dropping_bound_endpoints_closes_in_flight_proxy_connections() {
        // Internal server that accepts and then stays silent:
        // the proxied connection is fully established and idle
        // in both directions when the endpoint drops.
        let internal_port = ephemeral_loopback_port().expect("reserve internal port");
        let internal_addr = SocketAddr::from(([127, 0, 0, 1], internal_port));
        let upstream = TcpListener::bind(internal_addr).expect("bind upstream");
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = upstream.accept().expect("upstream accept");
            let _ = accepted_tx.send(());
            // Blocked reading: EOF here proves the proxy's
            // client-to-upstream loop ended on shutdown and
            // half-closed this socket (within its poll tick,
            // far inside the 5s read timeout).
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            let mut buf = [0u8; 16];
            stream.read(&mut buf).expect("upstream read")
        });

        let mapping = EndpointMapping::parse_publish("0:web").expect("parse -p 0:web");
        let bound = bind_mappings(std::slice::from_ref(&mapping)).expect("bind mappings");
        let outer = bound.addr().expect("outer addr");
        bound
            .primary()
            .expect("primary endpoint")
            .start_proxy(internal_addr);

        let mut client = TcpStream::connect(outer).expect("connect outer");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        // The proxy has dialled upstream and both copy loops
        // are parked in their poll reads.
        accepted_rx.recv().expect("upstream accepted");
        drop(bound);
        // Back direction: the proxy half-closes the client's
        // write side, so the idle client reads EOF instead of
        // hanging on its timeout.
        let mut buf = [0u8; 16];
        assert_eq!(
            client.read(&mut buf).expect("read after drop"),
            0,
            "in-flight connection must close when endpoints drop"
        );
        // Forward direction: upstream likewise reads EOF.
        assert_eq!(server.join().expect("server thread"), 0);
    }

    #[test]
    fn copy_polling_survives_last_activity_ahead_of_elapsed_sample() {
        // Regression: the idle check sampled `started.elapsed()`
        // and *then* loaded the shared `last_activity`. When the
        // opposite direction stored a fresher stamp between the
        // two, `elapsed - last_activity` underflowed, panicking
        // the copy thread in debug builds and wrapping into a
        // huge idle duration (instant teardown) in release.
        fn stream_pair() -> (TcpStream, TcpStream) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind pair listener");
            let addr = listener.local_addr().expect("pair listener addr");
            let client = TcpStream::connect(addr).expect("connect pair");
            let (server, _) = listener.accept().expect("accept pair");
            (client, server)
        }

        let (mut peer_in, src) = stream_pair();
        let (peer_out, dst) = stream_pair();
        let mut src = src;
        let mut dst = dst;
        src.set_read_timeout(Some(PROXY_POLL_TIMEOUT))
            .expect("read timeout");
        let mut peer_out = peer_out;
        peer_out
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");

        let started = Instant::now();
        // A stamp a minute in the future relative to the
        // elapsed samples the poll loop is about to take:
        // exactly the interleaving the other direction's
        // store produces.
        let last_activity = Arc::new(AtomicU64::new(60_000));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        {
            let shutdown = Arc::clone(&shutdown);
            let last_activity = Arc::clone(&last_activity);
            std::thread::spawn(move || {
                let result = copy_polling(&mut src, &mut dst, &shutdown, &last_activity, started)
                    .map_err(|err| err.to_string());
                let _ = done_tx.send(result);
            });
        }

        // Several poll ticks with no traffic: the loop must
        // neither panic nor idle-expire the connection.
        std::thread::sleep(Duration::from_millis(600));
        peer_in.write_all(b"ping").expect("write ping");
        let mut buf = [0u8; 4];
        peer_out.read_exact(&mut buf).expect("read ping");
        assert_eq!(&buf, b"ping");

        // Unidirectional streaming across more poll ticks
        // keeps flowing.
        std::thread::sleep(Duration::from_millis(300));
        peer_in.write_all(b"pong").expect("write pong");
        peer_out.read_exact(&mut buf).expect("read pong");
        assert_eq!(&buf, b"pong");

        shutdown.store(true, Ordering::Release);
        let result = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("copy loop ends on shutdown within a poll tick");
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn wait_until_accepting_times_out_without_listener() {
        let port = ephemeral_loopback_port().expect("reserve port");
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        assert!(!wait_until_accepting(addr, Duration::from_millis(100)));
    }

    #[test]
    fn wake_and_join_with_dead_wake_address_returns_promptly() {
        // The wake target has no listener, so every wake
        // connect fails. The helper must detach after its
        // bounded grace poll instead of joining a thread
        // that sleeps far longer than the grace window.
        let dead_port = ephemeral_loopback_port().expect("reserve dead port");
        let dead = SocketAddr::from(([127, 0, 0, 1], dead_port));
        let sleeper = std::thread::spawn(|| std::thread::sleep(Duration::from_secs(30)));
        let started = Instant::now();
        wake_and_join(vec![sleeper], dead);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "dead wake must not join: took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn proxy_connection_cap_is_shared_across_start_proxy_calls() {
        // Upstream accepts and holds every stream open, so
        // each proxied connection keeps its active slot.
        let internal_port = ephemeral_loopback_port().expect("reserve internal port");
        let internal_addr = SocketAddr::from(([127, 0, 0, 1], internal_port));
        let upstream = TcpListener::bind(internal_addr).expect("bind upstream");
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<()>();
        let upstream_thread = std::thread::spawn(move || {
            let mut held: Vec<TcpStream> = Vec::new();
            while let Ok((stream, _)) = upstream.accept() {
                let _ = accepted_tx.send(());
                held.push(stream);
            }
        });

        let mapping = EndpointMapping::parse_publish("0:web").expect("parse -p 0:web");
        let bound = bind_mappings(std::slice::from_ref(&mapping)).expect("bind mappings");
        let outer = bound.addr().expect("outer addr");
        let endpoint = bound.primary().expect("primary endpoint");
        // Two accept threads on one endpoint share one cap.
        endpoint.start_proxy(internal_addr);
        endpoint.start_proxy(internal_addr);

        let mut clients: Vec<TcpStream> = Vec::new();
        for _ in 0..MAX_PROXY_CONNECTIONS {
            let client = TcpStream::connect(outer).expect("connect outer at cap");
            clients.push(client);
        }
        for index in 0..MAX_PROXY_CONNECTIONS {
            accepted_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("upstream never accepted connection {index}"));
        }
        assert_eq!(
            endpoint.active.load(Ordering::SeqCst),
            MAX_PROXY_CONNECTIONS,
            "every held connection must occupy a slot"
        );

        // The next connection is accepted at OS level, then
        // dropped by the full semaphore: it reads EOF and
        // upstream never sees it.
        let mut overflow = TcpStream::connect(outer).expect("connect overflow client");
        overflow
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        let mut buf = [0u8; 1];
        match overflow.read(&mut buf) {
            Ok(0) | Err(_) => {}
            Ok(n) => panic!("overflow connection read {n} bytes, expected a clean drop"),
        }
        assert_eq!(
            accepted_rx.recv_timeout(Duration::from_millis(300)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "overflow connection must never reach upstream"
        );

        drop(clients);
        drop(bound);
        drop(upstream_thread);
    }
}
