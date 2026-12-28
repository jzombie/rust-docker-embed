#![doc = include_str!("../README.md")]
//! Serve `docker-embed` assets over HTTP, powered by axum.
//!
//! axum owns HTTP transport; this crate owns only the
//! embedded-assets semantics on top of it:
//!
//! - requests resolve under a staged key `prefix`
//!   (e.g. `"dist"`), with `..` traversal rejected;
//! - extensionless paths fall back to `index.html` (SPA routing),
//!   missing files with an extension return 404;
//! - responses carry `ETag` revalidation from each asset's OxDock
//!   SHA-256, immutable caching for hashed `assets/` files and
//!   `no-cache` otherwise, and `Content-Type` from `mime_guess`.
//!
//! ```rust,ignore
//! docker_embed::docker_embed! { name: Assets, context: "embedded-app" }
//!
//! fn main() {
//!     docker_embed_tiny_http_service::serve::<Assets>("127.0.0.1", 3000, "dist").unwrap();
//! }
//! ```

use docker_embed::EmbeddedAssets;
use std::io;

use docker_embed_extras::axum;
use docker_embed_extras::axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use docker_embed_extras::{mime_guess, percent_encoding, tokio};

/// One embedded file, detached from the generated accessor
/// type: the facade's [`docker_embed::EmbeddedAsset`], whose
/// SHA-256 surfaces here as the response `ETag`. The asset
/// surface itself is the facade's
/// [`docker_embed::EmbeddedAssets`] trait, implemented by
/// every `docker_embed!`-generated type; keys are always
/// full staged keys, including the serve prefix (e.g.
/// `"dist/index.html"`).
pub use docker_embed::EmbeddedAsset as Asset;

/// Reverse-proxy fallback (feature `proxy`): forwards HTTP and
/// WebSocket traffic to an upstream server, for debug builds that
/// keep their own routes and proxy the rest (for example to a Vite
/// dev server managed by `docker-embed-vite-dev-service`).
#[cfg(feature = "proxy")]
pub mod proxy;

#[cfg(feature = "proxy")]
pub use proxy::proxy_router;

/// Crate-wide constants: see the module for the full list.
#[cfg(feature = "proxy")]
pub(crate) mod constants;

/// Build the asset-serving router for `A` under `prefix` (e.g.
/// `"dist"`), without binding or blocking. [`serve`] is exactly
/// this router handed to [`serve_router`]; compose this router
/// with your own routes when the app needs more than static
/// assets on the same port, for example:
///
/// ```rust,ignore
/// let app = Router::new()
///     .route("/rpc", get(rpc_websocket))
///     .merge(docker_embed_tiny_http_service::assets_router::<Assets>("dist"));
/// docker_embed_tiny_http_service::serve_router("127.0.0.1", 3000, app)?;
/// ```
///
/// The returned router already has its state applied, so it
/// merges into an app router regardless of that router's state
/// type. `/` maps to `<prefix>/index.html`.
pub fn assets_router<A: EmbeddedAssets + 'static>(prefix: &str) -> Router {
    Router::new()
        .fallback(handle::<A>)
        .with_state(prefix.trim_matches('/').to_string())
}

/// Serve any axum `Router` (for example [`assets_router`] merged
/// with application routes) on `host`/`port` until killed.
///
/// Synchronous from the caller's point of view, like [`serve`]:
/// this builds its own tokio runtime and blocks in
/// `axum::serve`, so plain `fn main()` binaries need no async
/// plumbing. Returns `Err` only when the runtime or bind fails.
pub fn serve_router(host: &str, port: u16, app: Router) -> io::Result<()> {
    serve_router_on(std::net::TcpListener::bind((host, port))?, app)
}

/// Serve any axum `Router` on an already-bound listener
/// until killed: the same synchronous shape as
/// [`serve_router`], for runners that bind through
/// `docker_embed::endpoints` and hand over the claimed
/// socket instead of a host/port pair. The listener is
/// converted with tokio's `from_std`, so no second bind
/// happens.
pub fn serve_router_on(listener: std::net::TcpListener, app: Router) -> io::Result<()> {
    serve_router_on_all(vec![listener], app)
}

/// Serve any axum `Router` on every already-bound listener
/// until killed: one `axum::serve` task per listener on
/// one runtime (the router is cloned per socket), for
/// runners whose user published several outer ports to the
/// same inner endpoint (`-p 8080:3000 -p 8081:3000`). The
/// first listener to error ends the call; with no
/// listeners this is an `InvalidInput` error.
pub fn serve_router_on_all(listeners: Vec<std::net::TcpListener>, app: Router) -> io::Result<()> {
    if listeners.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no listeners to serve on",
        ));
    }
    let addrs = listeners
        .iter()
        .map(std::net::TcpListener::local_addr)
        .collect::<io::Result<Vec<_>>>()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut tasks = tokio::task::JoinSet::new();
            for (listener, addr) in listeners.into_iter().zip(addrs) {
                listener.set_nonblocking(true)?;
                let listener = tokio::net::TcpListener::from_std(listener)?;
                println!("serving at http://{addr} (Ctrl-C to stop)");
                let app = app.clone();
                tasks.spawn(async move { axum::serve(listener, app).await });
            }
            match tasks.join_next().await {
                Some(Ok(result)) => result,
                Some(Err(err)) => Err(io::Error::other(err)),
                None => Ok(()),
            }
        })
}

/// Serve `A` under `prefix` (e.g. `"dist"`) until killed.
///
/// `host`/`port` are the bind address; `prefix` is the staged key
/// prefix of the exported tree (`<dest>` from the
/// `docker_embed!` invocation), and `/` maps to
/// `<prefix>/index.html`. Synchronous from the caller's point of
/// view (it builds its own tokio runtime and blocks in
/// `axum::serve`), so plain `fn main()` binaries need no async
/// plumbing. Returns `Err` only when the runtime or bind fails;
/// per-request misses are 404 responses, not errors.
pub fn serve<A: EmbeddedAssets + 'static>(host: &str, port: u16, prefix: &str) -> io::Result<()> {
    serve_router(host, port, assets_router::<A>(prefix))
}

/// Serve `A` under `prefix` on an already-bound listener
/// until killed: [`serve`] on a runner-claimed socket
/// (see [`serve_router_on`]).
pub fn serve_on<A: EmbeddedAssets + 'static>(
    listener: std::net::TcpListener,
    prefix: &str,
) -> io::Result<()> {
    serve_router_on(listener, assets_router::<A>(prefix))
}

/// Serve `A` under `prefix` on every already-bound
/// listener until killed: [`serve_on`] for runners that
/// published several outer ports to one inner endpoint
/// (see [`serve_router_on_all`]).
pub fn serve_on_all<A: EmbeddedAssets + 'static>(
    listeners: Vec<std::net::TcpListener>,
    prefix: &str,
) -> io::Result<()> {
    serve_router_on_all(listeners, assets_router::<A>(prefix))
}

async fn handle<A: EmbeddedAssets>(
    State(prefix): State<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8()
        .map(|s| s.into_owned())
        .unwrap_or_else(|_| uri.path().to_string());
    let trimmed = path.trim_start_matches('/');
    if trimmed.split('/').any(|s| s == "..") {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    }
    let index = if prefix.is_empty() {
        "index.html".to_string()
    } else {
        format!("{prefix}/index.html")
    };
    let key = if trimmed.is_empty() {
        index.clone()
    } else if prefix.is_empty() {
        trimmed.to_string()
    } else {
        format!("{prefix}/{trimmed}")
    };
    let extensionless = !key.rsplit('/').next().unwrap_or("").contains('.');
    let Some((served_key, asset)) =
        A::embedded_file(&key)
            .map(|a| (key.clone(), a))
            .or_else(|| {
                A::embedded_file(&index)
                    .map(|a| (index.clone(), a))
                    .filter(|_| extensionless)
            })
    else {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    };

    let etag = format!(
        "\"{}\"",
        asset
            .sha256
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        == Some(etag.as_str())
    {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag)
            .body(Body::empty())
            .unwrap();
    }
    let cache = if served_key.split('/').any(|s| s == "assets") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .header(
            header::CONTENT_TYPE,
            mime_guess::from_path(&served_key)
                .first_or_octet_stream()
                .as_ref(),
        )
        .header(header::CACHE_CONTROL, cache)
        .header(header::ETAG, etag)
        .body(Body::from(asset.data.into_owned()))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    struct Fake;

    impl EmbeddedAssets for Fake {
        fn embedded_file(key: &str) -> Option<Asset> {
            let data: &'static [u8] = match key {
                "dist/index.html" => b"<div id=\"root\">",
                "dist/assets/app-abc123.js" => b"console.log(1)",
                _ => return None,
            };
            Some(Asset {
                data: Cow::Borrowed(data),
                sha256: [7; 32],
            })
        }
    }

    async fn get(path: &str) -> StatusCode {
        let uri: Uri = path.parse().unwrap();
        handle::<Fake>(State("dist".into()), HeaderMap::new(), uri)
            .await
            .status()
    }

    #[tokio::test]
    async fn serves_index_asset_and_spa_fallback() {
        assert_eq!(get("/").await, StatusCode::OK);
        assert_eq!(get("/assets/app-abc123.js").await, StatusCode::OK);
        assert_eq!(get("/some/client/route").await, StatusCode::OK);
    }

    #[test]
    fn serve_on_claimed_listener_serves_assets() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        // Runner-bound socket: bound here, served on as-is.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let addr = listener.local_addr().expect("listener addr");
        std::thread::spawn(move || {
            let _ = serve_on::<Fake>(listener, "dist");
        });

        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("read timeout");
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .expect("write request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        assert!(response.contains("200"), "response: {response}");
        assert!(
            response.contains("<div id=\"root\">"),
            "response: {response}"
        );
    }

    #[test]
    fn serve_on_all_claimed_listeners_serves_each() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        // Two runner-bound sockets (two outer ports
        // published to one inner endpoint): both serve.
        let listener_a = std::net::TcpListener::bind("127.0.0.1:0").expect("bind listener a");
        let listener_b = std::net::TcpListener::bind("127.0.0.1:0").expect("bind listener b");
        let addr_a = listener_a.local_addr().expect("addr a");
        let addr_b = listener_b.local_addr().expect("addr b");
        std::thread::spawn(move || {
            let _ = serve_on_all::<Fake>(vec![listener_a, listener_b], "dist");
        });

        for addr in [addr_a, addr_b] {
            let mut stream = TcpStream::connect(addr).expect("connect");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("read timeout");
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .expect("write request");
            let mut response = String::new();
            stream.read_to_string(&mut response).expect("read response");
            assert!(response.contains("200"), "response via {addr}: {response}");
            assert!(
                response.contains("<div id=\"root\">"),
                "assets via {addr}: {response}"
            );
        }
    }

    #[tokio::test]
    async fn misses_return_404() {
        assert_eq!(get("/missing.js").await, StatusCode::NOT_FOUND);
        assert_eq!(get("/../secret").await, StatusCode::NOT_FOUND);
        assert_eq!(get("/%2e%2e/secret").await, StatusCode::NOT_FOUND);
    }
}
