//! A tiny std-only HTTP server for assets embedded by
//! [`docker-embed`](https://crates.io/crates/docker-embed).
//!
//! The server is deliberately barebones — one thread per connection,
//! correct `Content-Type`/`Content-Length`, `ETag`/`If-None-Match`
//! from the SHA-256 OxDock stamps on each asset, immutable caching
//! for hashed `assets/` files, `no-cache` otherwise, and an SPA
//! fallback to `index.html` for extensionless paths. It is generic
//! over the asset-accessor type the `docker_embed!` macro generates:
//! implement [`EmbeddedAssets`] for it (or use
//! [`impl_embedded_assets!`]) and hand the config to [`serve`].
//!
//! ```rust,ignore
//! docker_embed::docker_embed! {
//!     name: Assets,
//!     context: "container",
//! }
//! docker_embed_tiny_http_service::impl_embedded_assets!(Assets);
//!
//! fn main() {
//!     let config = docker_embed_tiny_http_service::ServeConfig {
//!         host: "127.0.0.1".to_string(),
//!         port: 3000,
//!         prefix: "container/dist".to_string(),
//!     };
//!     docker_embed_tiny_http_service::serve::<Assets>(&config).unwrap();
//! }
//! ```
//!
//! `prefix` is the staged key prefix of the exported tree
//! (`<context>/<dest>` from the `docker_embed!` invocation); request
//! paths are resolved underneath it. This crate has no dependencies
//! and no async runtime — swap [`serve`] for axum/actix when an app
//! outgrows it; the assets come from the same accessor either way.

use std::borrow::Cow;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// One embedded file, detached from the generated accessor type:
/// statically borrowed bytes plus the SHA-256 OxDock stamped on the
/// asset at compile time.
pub struct Asset {
    pub data: Cow<'static, [u8]>,
    pub sha256: [u8; 32],
}

/// The surface the server needs from a `docker_embed!`-generated
/// accessor struct. Implement it by hand or with
/// [`impl_embedded_assets!`].
pub trait EmbeddedAssets {
    fn get(key: &str) -> Option<Asset>;
    fn names() -> Vec<String>;
}

/// Implement [`EmbeddedAssets`] for a generated accessor type by
/// delegating to its inherent `get`/`iter` methods.
#[macro_export]
macro_rules! impl_embedded_assets {
    ($t:ty) => {
        impl $crate::EmbeddedAssets for $t {
            fn get(key: &str) -> Option<$crate::Asset> {
                <$t>::get(key).map(|f| $crate::Asset {
                    data: f.data,
                    sha256: f.metadata.sha256_hash(),
                })
            }
            fn names() -> Vec<String> {
                <$t>::iter().map(|n| n.into_owned()).collect()
            }
        }
    };
}

/// Where to bind, and which staged key prefix to serve from.
pub struct ServeConfig {
    pub host: String,
    pub port: u16,
    /// Staged prefix of the exported tree, e.g. `container/dist`.
    /// A trailing slash is ignored; empty serves from the root.
    pub prefix: String,
}

impl Default for ServeConfig {
    fn default() -> Self {
        ServeConfig {
            host: "127.0.0.1".to_string(),
            port: 3000,
            prefix: String::new(),
        }
    }
}

/// Print every embedded asset (path and byte length) and the total.
/// Handy behind a `--list` CLI flag.
pub fn print_assets<A: EmbeddedAssets>() {
    let mut total = 0usize;
    for name in A::names() {
        let len = A::get(&name).map(|a| a.data.len()).unwrap_or(0);
        total += len;
        println!("  {len:>9}  {name}");
    }
    println!("embedded: {total} bytes total");
}

/// Serve `A`'s assets under `config.prefix` until killed. Blocks;
/// one thread per connection.
pub fn serve<A: EmbeddedAssets>(config: &ServeConfig) -> io::Result<()> {
    let listener = TcpListener::bind((config.host.as_str(), config.port))?;
    let prefix = config.prefix.trim_matches('/').to_string();
    println!(
        "serving embedded assets at http://{}:{} (Ctrl-C to stop)",
        config.host, config.port
    );
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let prefix = prefix.clone();
                std::thread::spawn(move || handle::<A>(stream, &prefix));
            }
            Err(err) => eprintln!("warning: accept failed: {err}"),
        }
    }
    Ok(())
}

fn handle<A: EmbeddedAssets>(mut stream: TcpStream, prefix: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        let _ = respond(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            b"method not allowed\n",
            true,
        );
        return;
    }

    let mut if_none_match = None;
    for _ in 0..100 {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.trim().eq_ignore_ascii_case("if-none-match")
                {
                    if_none_match = Some(value.trim().to_string());
                }
            }
        }
    }

    let path = target.split('?').next().unwrap_or("/");
    let Some((key, asset)) = resolve::<A>(prefix, path) else {
        let _ = respond(
            &mut stream,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"not found\n",
            method == "HEAD",
        );
        return;
    };

    let etag = format!("\"{}\"", hex(&asset.sha256));
    if if_none_match.as_deref() == Some(etag.as_str()) {
        let _ = write!(
            stream,
            "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n"
        );
        return;
    }

    // Content-hashed files under an `assets/` directory (Vite's
    // convention) can be cached forever; everything else revalidates.
    let cache_control = if key.split('/').any(|segment| segment == "assets") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {cache_control}\r\nETag: {etag}\r\nConnection: close\r\n\r\n",
            mime_type(&key),
            asset.data.len()
        )
        .as_bytes(),
    );
    if method == "GET" {
        let _ = stream.write_all(&asset.data);
    }
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    head_only: bool,
) -> io::Result<()> {
    stream.write_all(
        format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    )?;
    if !head_only {
        stream.write_all(body)?;
    }
    Ok(())
}

fn index_key(prefix: &str) -> String {
    if prefix.is_empty() {
        "index.html".to_string()
    } else {
        format!("{prefix}/index.html")
    }
}

/// Map a request path to its embedded key, rejecting traversal.
fn asset_key(prefix: &str, path: &str) -> Option<String> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(index_key(prefix));
    }
    if trimmed.split('/').any(|segment| segment == "..") {
        return None;
    }
    if prefix.is_empty() {
        Some(trimmed.to_string())
    } else {
        Some(format!("{prefix}/{trimmed}"))
    }
}

/// Exact asset → SPA fallback for extensionless paths → `None`.
fn resolve<A: EmbeddedAssets>(prefix: &str, path: &str) -> Option<(String, Asset)> {
    let key = asset_key(prefix, path)?;
    match A::get(&key) {
        Some(asset) => Some((key, asset)),
        None if !has_extension(&key) => {
            let index = index_key(prefix);
            A::get(&index).map(|asset| (index, asset))
        }
        None => None,
    }
}

fn has_extension(key: &str) -> bool {
    key.rsplit('/').next().unwrap_or(key).contains('.')
}

fn mime_type(key: &str) -> &'static str {
    match key
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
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
        _ => "application/octet-stream",
    }
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    fn asset(data: &'static [u8]) -> Asset {
        Asset {
            data: Cow::Borrowed(data),
            sha256: [7; 32],
        }
    }

    impl EmbeddedAssets for Fake {
        fn get(key: &str) -> Option<Asset> {
            match key {
                "dist/index.html" => Some(asset(b"<div id=\"root\">")),
                "dist/assets/app-abc123.js" => Some(asset(b"console.log(1)")),
                "dist/data.txt" => Some(asset(b"hello")),
                _ => None,
            }
        }
        fn names() -> Vec<String> {
            vec![
                "dist/index.html".to_string(),
                "dist/assets/app-abc123.js".to_string(),
                "dist/data.txt".to_string(),
            ]
        }
    }

    #[test]
    fn asset_key_maps_under_prefix_and_rejects_traversal() {
        assert_eq!(
            asset_key("dist", "/assets/app.js"),
            Some("dist/assets/app.js".to_string())
        );
        assert_eq!(asset_key("dist", "/"), Some("dist/index.html".to_string()));
        assert_eq!(asset_key("dist", "/../secret"), None);
        assert_eq!(asset_key("dist", "/a/../../b"), None);
        assert_eq!(asset_key("", "/data.txt"), Some("data.txt".to_string()));
        assert_eq!(asset_key("", "/"), Some("index.html".to_string()));
    }

    #[test]
    fn resolve_exact_fallback_and_miss() {
        let (key, _) = resolve::<Fake>("dist", "/").unwrap();
        assert_eq!(key, "dist/index.html");

        let (key, _) = resolve::<Fake>("dist", "/assets/app-abc123.js").unwrap();
        assert_eq!(key, "dist/assets/app-abc123.js");

        // Extensionless SPA route falls back to index.html.
        let (key, _) = resolve::<Fake>("dist", "/some/client/route").unwrap();
        assert_eq!(key, "dist/index.html");

        // Missing file with an extension is a miss.
        assert!(resolve::<Fake>("dist", "/missing.js").is_none());
        assert!(resolve::<Fake>("dist", "/../secret").is_none());
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_type("a/b/index.html"), "text/html; charset=utf-8");
        assert_eq!(mime_type("a/app.JS"), "text/javascript; charset=utf-8");
        assert_eq!(mime_type("a/mod.wasm"), "application/wasm");
        assert_eq!(mime_type("a/noext"), "application/octet-stream");
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(hex(&[0xab; 32]), "ab".repeat(32));
    }
}
