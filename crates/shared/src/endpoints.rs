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
use std::io;
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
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
        if !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit()) {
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
/// anything else must be a service name. An optional
/// `tcp:` qualifier is accepted and dropped; `udp:` is
/// rejected because every endpoint here is TCP.
fn parse_inner(text: &str, raw: &str) -> Result<EndpointRef, String> {
    let text = text.trim();
    let text = if let Some(rest) = text.strip_prefix("tcp:") {
        rest
    } else if text.starts_with("udp:") {
        return Err(format!(
            "-p value {raw:?} uses udp, but endpoints are TCP only"
        ));
    } else {
        text
    };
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
    pub fn start_proxy(&self, target: SocketAddr) {
        start_proxy(Arc::clone(&self.listener), target);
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

/// Accept on a runner-bound listener forever, spawning
/// one forwarding thread-pair per connection. Detached on
/// purpose: process exit (main returning) ends the loop.
/// Accept errors back off briefly instead of spinning.
pub fn start_proxy(listener: Arc<TcpListener>, target: SocketAddr) {
    std::thread::spawn(move || {
        loop {
            match listener.accept() {
                Ok((client, _)) => {
                    std::thread::spawn(move || proxy_connection(client, target));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    });
}

// Forward bytes both ways between one accepted client and
// the target until either side closes, then shut both
// writes down so the peer sees EOF instead of a hang.
fn proxy_connection(mut client: TcpStream, target: SocketAddr) {
    let Ok(mut upstream) = TcpStream::connect(target) else {
        return;
    };
    let Ok(mut client_read) = client.try_clone() else {
        return;
    };
    let Ok(mut upstream_write) = upstream.try_clone() else {
        return;
    };
    let back = std::thread::spawn(move || {
        let _ = io::copy(&mut upstream, &mut client);
        let _ = client.shutdown(Shutdown::Write);
    });
    let _ = io::copy(&mut client_read, &mut upstream_write);
    let _ = upstream_write.shutdown(Shutdown::Write);
    let _ = back.join();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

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
    fn wait_until_accepting_times_out_without_listener() {
        let port = ephemeral_loopback_port().expect("reserve port");
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        assert!(!wait_until_accepting(addr, Duration::from_millis(100)));
    }
}
