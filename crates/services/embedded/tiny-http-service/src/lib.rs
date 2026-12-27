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
//! docker_embed::docker_embed! { name: Assets, context: "container" }
//! docker_embed_tiny_http_service::register_assets!(Assets);
//!
//! fn main() {
//!     docker_embed_tiny_http_service::serve::<Assets>("127.0.0.1", 3000, "dist").unwrap();
//! }
//! ```

use std::{borrow::Cow, io};

use docker_embed_extras::axum;
use docker_embed_extras::axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use docker_embed_extras::{mime_guess, percent_encoding, tokio};

/// One embedded file, detached from the generated accessor type.
pub struct Asset {
    /// File bytes (borrowed from the binary's static tables).
    pub data: Cow<'static, [u8]>,
    /// SHA-256 stamped by OxDock at compile time; surfaced here as
    /// the response `ETag`.
    pub sha256: [u8; 32],
}

/// The surface this service needs from a `docker_embed!`-generated
/// accessor struct. Keys are always full staged keys, including the
/// serve prefix (e.g. `"dist/index.html"`).
pub trait EmbeddedAssets {
    /// Look up one asset by full staged key; `None` on a miss.
    fn get(key: &str) -> Option<Asset>;
}

/// Reverse-proxy fallback (feature `proxy`): forwards HTTP and
/// WebSocket traffic to an upstream server, for debug builds that
/// keep their own routes and proxy the rest (for example to a Vite
/// dev server managed by `docker-embed-vite-dev-service`).
#[cfg(feature = "proxy")]
pub mod proxy;

#[cfg(feature = "proxy")]
pub use proxy::proxy_router;

/// Register a `docker_embed!`-generated accessor type as an
/// [`EmbeddedAssets`] source for [`serve`]. This macro does exactly
/// one repetitive thing: adapt OxDock's generated `EmbeddedFile`
/// to this crate's [`Asset`] shape, and expands to precisely:
///
/// ```rust,ignore
/// impl EmbeddedAssets for Assets {
///     fn get(key: &str) -> Option<Asset> {
///         Assets::get(key).map(|f| Asset {
///             data: f.data,
///             sha256: f.metadata.sha256_hash(),
///         })
///     }
/// }
/// ```
///
/// Write that by hand instead if you prefer zero macro magic; the
/// macro exists only to save repeating it in every binary.
#[macro_export]
macro_rules! register_assets {
    ($t:ty) => {
        impl $crate::EmbeddedAssets for $t {
            fn get(key: &str) -> Option<$crate::Asset> {
                <$t>::get(key).map(|f| $crate::Asset {
                    data: f.data,
                    sha256: f.metadata.sha256_hash(),
                })
            }
        }
    };
}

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
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::bind((host, port)).await?;
            println!("serving at http://{host}:{port} (Ctrl-C to stop)");
            axum::serve(listener, app).await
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
    let Some((served_key, asset)) = A::get(&key).map(|a| (key.clone(), a)).or_else(|| {
        A::get(&index)
            .map(|a| (index.clone(), a))
            .filter(|_| extensionless)
    }) else {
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
        fn get(key: &str) -> Option<Asset> {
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

    #[tokio::test]
    async fn misses_return_404() {
        assert_eq!(get("/missing.js").await, StatusCode::NOT_FOUND);
        assert_eq!(get("/../secret").await, StatusCode::NOT_FOUND);
        assert_eq!(get("/%2e%2e/secret").await, StatusCode::NOT_FOUND);
    }
}
